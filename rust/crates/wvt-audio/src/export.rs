//! Demodulates a part of a file into a WAV file, faster than real time.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use bstr::BString;
use wvt_common::{log_debug, log_info};
use wvt_dsp::engine::Source;
use wvt_io::iq_file::IqFile;
use wvt_io::wav::WavWriter;

use crate::demod::{AudioDemod, AudioParams};
use crate::RATE;

#[derive(Clone)]
pub struct WavExportConfig {
    pub src: Source,
    pub s0: i64,
    pub s1: i64,
    pub params: AudioParams,
    pub path: BString,
}

#[derive(Debug, Clone, Default)]
pub struct Status {
    pub active: bool,
    /// 0 to 1.
    pub progress: f64,
    pub path: BString,
    /// Why it stopped early, or "".
    pub error: String,
    pub seconds: f64,
}

#[derive(Default)]
struct Shared {
    active: AtomicBool,
    cancel: AtomicBool,
    /// The bits of the progress and of the seconds.
    progress: AtomicU64,
    seconds: AtomicU64,
    error: Mutex<String>,
}

/// Dropping it stops the export; the file keeps what was written.
pub struct WavExportJob {
    path: BString,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}
impl WavExportJob {
    pub fn start(cfg: WavExportConfig) -> Result<WavExportJob, String> {
        let refuse = |e: String| {
            log_debug!("audio", "WAV export: {e}");
            e
        };
        let file = cfg.src.file.clone().filter(|_| cfg.src.fs > 0.0 && cfg.s1 > cfg.s0);
        let file = file.ok_or_else(|| refuse("nothing to export".into()))?;
        let wav = WavWriter::create(&cfg.path, RATE).map_err(refuse)?;
        let (mode, path) = (cfg.params.mode.name(), cfg.path.clone());
        log_info!("audio", "exporting {mode} audio of samples {}-{} to {path}", cfg.s0, cfg.s1);
        let shared = Arc::new(Shared { active: AtomicBool::new(true), ..Default::default() });
        let s = shared.clone();
        let thread = std::thread::spawn(move || {
            let result = run(&cfg, &file, wav, &s);
            let seconds = f64::from_bits(s.seconds.load(Relaxed));
            log_info!("audio", "WAV export {}: {seconds:.3} s", result.as_ref().err().map_or("done", |e| e));
            *s.error.lock().unwrap_or_else(PoisonError::into_inner) = result.err().unwrap_or_default();
            s.active.store(false, Release);
        });
        Ok(WavExportJob { path, shared, thread: Some(thread) })
    }
    /// Stops it and waits for its end.
    pub fn cancel(&mut self) {
        self.shared.cancel.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
    pub fn status(&self) -> Status {
        let s = &self.shared;
        let active = s.active.load(Acquire); // first: then the rest is final
        Status {
            active,
            progress: f64::from_bits(s.progress.load(Relaxed)),
            path: self.path.clone(),
            error: s.error.lock().unwrap_or_else(PoisonError::into_inner).clone(),
            seconds: f64::from_bits(s.seconds.load(Relaxed)),
        }
    }
}
impl Drop for WavExportJob {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn run(cfg: &WavExportConfig, file: &IqFile, mut wav: WavWriter, s: &Shared) -> Result<(), String> {
    let mut d = AudioDemod::new(cfg.src.fs, RATE.into(), &cfg.params);
    let block = ((cfg.src.fs * 0.05) as i64).clamp(4096, 1 << 21);
    let (mut x, mut out) = (Vec::new(), Vec::new());
    let mut at = cfg.s0;
    while at < cfg.s1 {
        if s.cancel.load(Relaxed) {
            return Err("cancelled".into());
        }
        x.resize(block.min(cfg.s1 - at) as usize, [0.0; 2]);
        file.read(&cfg.src.fp, at, &mut x);
        out.clear();
        d.process(&x, &mut out);
        wav.write(&out)?;
        at += x.len() as i64;
        let progress = (at - cfg.s0) as f64 / (cfg.s1 - cfg.s0) as f64;
        s.progress.store(progress.to_bits(), Relaxed);
        s.seconds.store(wav.seconds().to_bits(), Relaxed);
    }
    Ok(())
}
