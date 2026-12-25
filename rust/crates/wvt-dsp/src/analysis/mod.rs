//! Signal analysis of a file region (issue #111): the calculations of the Analysis
//! window and of --analyze. Each one reads the channel output of a sample range
//! (`ChannelReader`: the channel filter, or the file's samples).
//!
//! The kinds that look at every sample (measurements, spectrum, pulses, the template
//! search, signal detection) read the range in blocks, so a range can be the whole
//! file. The others hold the samples in memory, and use at most `max_samples` of them
//! (`AnaRes::used` says how many).
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use wvt_common::progress::Progress;

use crate::detect::{self, DetectParams, DetectRes, Detection, Layout};
use crate::engine::{CancelFn, Channel, ChannelReader, Source};

mod bits;
mod correlate;
mod math;
mod options;
mod phase;
mod pulses;
mod report;
mod spectrum;
mod symbols;

pub use bits::{bit_periods, bit_rows, find_bits, parse_bit_pattern, BitPeriod, PERIOD_BITS};
pub use correlate::{AutocorrRes, CorrelationParams, CycloParams, CycloRes, Peak, SearchRes};
pub(crate) use math::mul_conj;
pub use math::{next_pow2, welch_psd, PowerLine, Psd};
use math::{Ctx, Stop};
pub use options::OPTION_HELP;
pub use phase::{PhaseNoiseParams, PhaseNoiseRes, PhaseSpur};
pub use pulses::*;
pub use spectrum::*;
pub use symbols::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnaKind {
    #[default]
    Measure,
    Spectrum,
    Histogram,
    Constellation,
    Pulses,
    Correlation,
    Symbols,
    Cyclo,
    Demod,
    Detect,
    PhaseNoise,
    RangeDoppler,
}
impl AnaKind {
    pub const ALL: [AnaKind; 12] = [
        Self::Measure,
        Self::Spectrum,
        Self::Histogram,
        Self::Constellation,
        Self::Pulses,
        Self::Correlation,
        Self::Symbols,
        Self::Cyclo,
        Self::Demod,
        Self::Detect,
        Self::PhaseNoise,
        Self::RangeDoppler,
    ];
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Measure => ("measure", "Measurements"),
            Self::Spectrum => ("spectrum", "Spectrum"),
            Self::Histogram => ("histogram", "Histograms"),
            Self::Constellation => ("constellation", "Constellation"),
            Self::Pulses => ("pulses", "Pulses"),
            Self::Correlation => ("correlation", "Correlation"),
            Self::Symbols => ("symbols", "Symbols"),
            Self::Cyclo => ("cyclo", "Cyclostationary"),
            Self::Demod => ("demod", "Demodulation"),
            Self::Detect => ("detect", "Detection"),
            Self::PhaseNoise => ("phasenoise", "Phase noise"),
            Self::RangeDoppler => ("rangedoppler", "Range-Doppler"),
        }
    }
    /// The --analyze name.
    pub fn name(self) -> &'static str {
        self.names().0
    }
    /// The label of the tab.
    pub fn label(self) -> &'static str {
        self.names().1
    }
    pub fn from_name(s: &str) -> Option<AnaKind> {
        Self::ALL.into_iter().find(|k| k.name() == s)
    }
}

/// The input: a sample range of a file and the channel that reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct AnaRegion {
    pub src: Source,
    /// Input samples: \[s0, s1).
    pub s0: i64,
    pub s1: i64,
    pub chan: Option<Channel>,
    /// The outputs held in memory (by the kinds that hold them).
    pub max_samples: i64,
}
impl Default for AnaRegion {
    fn default() -> Self {
        AnaRegion { src: Source::default(), s0: 0, s1: 0, chan: None, max_samples: 16_000_000 }
    }
}

/// What to calculate, with the settings of all the kinds.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AnaReq {
    pub kind: AnaKind,
    pub reg: AnaRegion,
    pub measure: MeasureParams,
    pub spectrum: SpectrumParams,
    pub hist: HistogramParams,
    pub cons: ConstellationParams,
    pub pulse: PulseParams,
    pub corr: CorrelationParams,
    pub sym: SymbolParams,
    pub cyclo: CycloParams,
    pub digital: DigitalParams,
    pub detect: DetectParams,
    pub phase: PhaseNoiseParams,
    pub rdop: RangeDopplerParams,
}
impl AnaReq {
    /// With only the settings of its kind (the others at their defaults), so that a
    /// change on one tab does not make the result of another tab old.
    pub fn only_kind(&self) -> AnaReq {
        let r = self;
        let o = AnaReq { kind: r.kind, reg: r.reg.clone(), ..Default::default() };
        match r.kind {
            AnaKind::Measure => AnaReq { measure: r.measure, ..o },
            AnaKind::Spectrum => AnaReq { spectrum: r.spectrum, ..o },
            AnaKind::Histogram => AnaReq { hist: r.hist, ..o },
            AnaKind::Constellation => AnaReq { cons: r.cons, ..o },
            AnaKind::Pulses => AnaReq { pulse: r.pulse, ..o },
            AnaKind::Correlation => AnaReq { corr: r.corr, ..o },
            AnaKind::Symbols => AnaReq { sym: r.sym, ..o },
            AnaKind::Cyclo => AnaReq { cyclo: r.cyclo, ..o },
            AnaKind::Demod => AnaReq { digital: r.digital, ..o },
            AnaKind::Detect => AnaReq { detect: r.detect.clone(), ..o },
            AnaKind::PhaseNoise => AnaReq { phase: r.phase, ..o },
            // With its pulse detection.
            AnaKind::RangeDoppler => AnaReq { rdop: r.rdop.clone(), pulse: r.pulse, ..o },
        }
    }
}

/// The result of one kind.
#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    Measure(MeasureRes),
    Spectrum(SpectrumRes),
    Histogram(HistogramRes),
    Constellation(ConstellationRes),
    Pulses(PulseRes),
    Autocorrelation(AutocorrRes),
    /// Or why there was no search.
    Search(Result<SearchRes, String>),
    Symbols(SymbolRes),
    Cyclo(CycloRes),
    Demod(DigitalRes),
    Detect(DetectRes),
    PhaseNoise(PhaseNoiseRes),
    RangeDoppler(RangeDopplerRes),
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnaRes {
    pub req: AnaReq,
    /// The rate and the center (absolute Hz) of the channel output.
    pub rate: f64,
    pub center: f64,
    /// The outputs in the region, and the outputs that the kind used.
    pub wanted: i64,
    pub used: i64,
    /// The file time of the first output used.
    pub t0: f64,
    /// The time taken.
    pub seconds: f64,
    /// FFTs ran on the GPU (the template search, the cyclostationary analysis, the detection,
    /// range and Doppler).
    pub gpu: bool,
    /// Or why there is no result.
    pub out: Result<Output, String>,
}

/// `None` when cancelled.
pub fn compute(r: &AnaReq, cancelled: CancelFn, progress: Option<&Progress>) -> Option<AnaRes> {
    let start = Instant::now();
    let g = &r.reg;
    let mut res = AnaRes {
        req: r.clone(),
        rate: 0.0,
        center: 0.0,
        wanted: 0,
        used: 0,
        t0: 0.0,
        seconds: 0.0,
        gpu: false,
        out: Err("No file is open.".into()),
    };
    if g.src.file.is_none() {
        return Some(res);
    }
    let rd = ChannelReader::new(&g.src, g.chan);
    let j0 = rd.out_index(g.s0);
    (res.rate, res.center, res.t0) = (rd.rate(), rd.center(), rd.time_of(j0 as f64));
    res.wanted = (rd.out_index(g.s1) - j0).max(0);
    let search = r.kind == AnaKind::Correlation && r.corr.search;
    if res.wanted < 16 && !search {
        res.out = Err("The region is too short. Select a longer region.".into());
        return Some(res);
    }
    let streams = matches!(
        r.kind,
        AnaKind::Measure | AnaKind::Spectrum | AnaKind::Pulses | AnaKind::Detect | AnaKind::RangeDoppler
    );
    let n = if streams { res.wanted } else { res.wanted.min(g.max_samples.max(16)) };
    res.used = n;
    let gpu = AtomicBool::new(false);
    let c = Ctx { rd: &rd, j0, n, cancelled, progress, gpu: &gpu };
    let out = match r.kind {
        AnaKind::Measure => measure(&c, &r.measure).map(Output::Measure),
        AnaKind::Spectrum => spectrum(&c, &r.spectrum).map(Output::Spectrum),
        AnaKind::Histogram => histogram(&c, &r.hist).map(Output::Histogram),
        AnaKind::Constellation => constellation(&c, &r.cons, &mut res.used).map(Output::Constellation),
        AnaKind::Pulses => pulses(&c, &r.pulse).map(Output::Pulses),
        AnaKind::Correlation if search => match correlate::search(&c, &r.corr) {
            Ok((s, at)) => {
                (res.used, res.wanted, res.t0) = (at.n, at.n, rd.time_of(at.start as f64));
                Ok(Output::Search(Ok(s)))
            }
            Err(Stop::Failed(e)) => Ok(Output::Search(Err(e))),
            Err(e) => Err(e),
        },
        AnaKind::Correlation => correlate::autocorrelation(&c, &mut res.used).map(Output::Autocorrelation),
        AnaKind::Symbols => symbols(&c, &r.sym).map(Output::Symbols),
        AnaKind::Cyclo => correlate::cyclo(&c, &r.cyclo, &mut res.used).map(Output::Cyclo),
        AnaKind::Demod => digital(&c, &r.digital).map(Output::Demod),
        AnaKind::Detect => detection(&c, &r.detect, g.chan.map(|c| c.bw)).map(Output::Detect),
        AnaKind::PhaseNoise => phase::phase_noise(&c, &r.phase, g.chan.map(|c| c.bw)).map(Output::PhaseNoise),
        AnaKind::RangeDoppler => range_doppler(&c, &r.rdop, &r.pulse).map(Output::RangeDoppler),
    };
    res.out = match out {
        Ok(o) => Ok(o),
        Err(Stop::Failed(e)) => Err(e),
        Err(Stop::Cancelled) => return None,
    };
    res.seconds = start.elapsed().as_secs_f64();
    res.gpu = gpu.into_inner();
    Some(res)
}

/// A spectrogram of the region (rows of averaged FFTs), a threshold over the noise
/// floor on each cell, and the cells over it linked from row to row into signals.
/// docs/MANUAL.md, "The detection calculations".
fn detection(c: &Ctx, p: &DetectParams, chan_bw: Option<f64>) -> Result<DetectRes, Stop> {
    let l = Layout::new(p, c.n, c.rate())?;
    let mut read = |j: i64, y: &mut [crate::Cf32]| c.read(j, y).is_ok();
    let grids = detect::spectrogram(&l, c.j0, &mut read, false, c.cancelled, c.progress, Some(c.gpu));
    let [grid, _] = grids.ok_or(Stop::Cancelled)?;
    // The searched bins: the passband of the channel filter, or all of them.
    let bins = chan_bw.map_or((0, l.nfft), |bw| {
        let half = 0.5 * c.rate().min(bw) / (c.rate() / l.nfft as f64);
        let mid = (l.nfft / 2) as f64;
        let ka = ((mid - half).ceil().max(0.0) as usize).min(l.nfft - 1);
        (ka, ((mid + half).floor() as usize + 1).clamp(ka + 1, l.nfft))
    });
    let time = |s: i64| c.rd.time_of((c.j0 + s) as f64);
    let region = detect::Region { n: c.n, rate: c.rate(), center: c.rd.center(), bins, time: &time };
    let found = detect::find(&grid, &l, p, &region, None, c.cancelled).ok_or(Stop::Cancelled)??;
    c.check()?;
    Ok(found)
}

/// The region of one detected signal for another kind, inside `within`: its time and
/// its band through the channel filter. For the pulses with a margin, so that the
/// first and the last pulse have both edges.
pub fn detect_region(g: &AnaRegion, d: &DetectRes, u: &Detection, kind: AnaKind, within: (i64, i64)) -> AnaRegion {
    let margin = if kind == AnaKind::Pulses { (0.1 * u.duration()).max(2.0 * d.row_s) } else { 0.0 };
    let at = |t: f64, lo: i64| ((t * g.src.fs).round() as i64).min(within.1).max(lo);
    let s0 = at(u.t0 - margin, within.0);
    let bw = (1.2 * u.bw()).max(d.rbw_hz).min(g.src.fs);
    AnaRegion {
        src: g.src.clone(),
        s0,
        s1: at(u.t1 + margin, s0),
        chan: Some(Channel { offset: u.f_center - g.src.fc, bw, ..g.chan.unwrap_or_default() }),
        max_samples: g.max_samples,
    }
}
