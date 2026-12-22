//! The parameters of a generated waveform, and which of them make sense.
use bstr::BString;
use wvt_common::num::fmt_si;
use wvt_io::format::FormatParams;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GenMode {
    #[default]
    Cw,
    Pulsed,
    Playback,
    Chain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EdgeShape {
    #[default]
    Rect,
    Linear,
    RaisedCos,
    Gaussian,
}
impl EdgeShape {
    pub fn name(self) -> &'static str {
        match self {
            Self::Rect => "Rectangular",
            Self::Linear => "Linear",
            Self::RaisedCos => "Raised cosine",
            Self::Gaussian => "Gaussian",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PriPattern {
    #[default]
    Fixed,
    Stagger,
    Jitter,
}
impl PriPattern {
    pub fn name(self) -> &'static str {
        match self {
            Self::Fixed => "Fixed",
            Self::Stagger => "Stagger",
            Self::Jitter => "Jitter",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IntraMod {
    #[default]
    None,
    LfmUp,
    LfmDown,
    LfmTriangle,
    Barker,
}
impl IntraMod {
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::LfmUp => "LFM up-chirp",
            Self::LfmDown => "LFM down-chirp",
            Self::LfmTriangle => "LFM triangle",
            Self::Barker => "Barker code",
        }
    }
}

/// Sweeps (issue #28), for CW and pulsed signals. Stepped is for the
/// frequency only: it holds From, From + step, ... up to To for one dwell each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SweepShape {
    #[default]
    Off,
    RampUp,
    RampDown,
    Triangle,
    Stepped,
}
impl SweepShape {
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::RampUp => "Ramp up",
            Self::RampDown => "Ramp down",
            Self::Triangle => "Triangle",
            Self::Stepped => "Stepped",
        }
    }
}

pub const BARKER_LENGTHS: [i32; 7] = [2, 3, 4, 5, 7, 11, 13];

/// One recording in a chain (issue #27).
#[derive(Debug, Clone, PartialEq)]
pub struct ChainItem {
    /// The data file (a .sigmf-data, or raw samples).
    pub path: BString,
    pub fp: FormatParams,
    /// Its sample rate; resampled to the output rate if different (0 = the same).
    pub file_rate: f64,
    /// The segment to play, s (length 0 = to the end).
    pub start: f64,
    pub len: f64,
    /// Its baseband lands at fc + offset, Hz.
    pub offset: f64,
    /// Play the samples as recorded; otherwise scale the peak to `amp_db`.
    pub keep_level: bool,
    /// dBFS
    pub amp_db: f64,
    /// Plays in a row.
    pub repeats: i32,
    /// Silence after each play, s.
    pub gap_after: f64,
}

impl Default for ChainItem {
    fn default() -> Self {
        ChainItem {
            path: BString::default(),
            fp: FormatParams::default(),
            file_rate: 0.0,
            start: 0.0,
            len: 0.0,
            offset: 0.0,
            keep_level: true,
            amp_db: -6.0,
            repeats: 1,
            gap_after: 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WaveformParams {
    pub mode: GenMode,
    /// S/s
    pub rate: f64,
    /// RF center frequency, Hz
    pub fc: f64,
    /// Carrier offset from fc, Hz
    pub offset: f64,
    /// Peak amplitude, dBFS
    pub amp_db: f64,
    pub phase_deg: f64,
    /// CW: linear drift (ignored while the frequency sweeps)
    pub drift_hz_per_sec: f64,

    /// Replaces `offset`
    pub f_sweep: SweepShape,
    pub f_from: f64,
    pub f_to: f64,
    /// s (a stepped sweep derives it from the step and the dwell)
    pub sweep_period: f64,
    pub f_step: f64,
    pub f_dwell: f64,
    /// Replaces `amp_db`; not Stepped
    pub a_sweep: SweepShape,
    pub a_from: f64,
    pub a_to: f64,

    /// Pulsed. The pulse width is the whole on-time, edges included.
    pub pri: f64,
    pub pw: f64,
    pub edge: EdgeShape,
    pub rise: f64,
    pub fall: f64,
    pub pri_pattern: PriPattern,
    pub stagger: Vec<f64>,
    pub jitter_pct: f64,
    pub seed: u32,
    /// Pulses per burst, 0 = a continuous train
    pub burst_pulses: i32,
    pub burst_gap: f64,
    pub start_delay: f64,
    pub intra: IntraMod,
    pub chirp_bw: f64,
    pub barker_len: i32,

    /// Playback of a recording
    pub play_path: BString,
    pub play_fp: FormatParams,
    pub play_rate: f64,
    pub play_start: f64,
    pub play_len: f64,
    pub play_loop: bool,
    pub play_gap: f64,

    pub chain: Vec<ChainItem>,
    /// 0 = until stopped
    pub chain_loops: i32,

    /// Impairments
    pub noise: bool,
    pub snr_db: f64,
    pub dc_i: f64,
    pub dc_q: f64,
    pub iq_gain_db: f64,
    pub iq_phase_deg: f64,
    pub linewidth: f64,
}

impl Default for WaveformParams {
    fn default() -> Self {
        WaveformParams {
            mode: GenMode::Cw,
            rate: 2e6,
            fc: 100e6,
            offset: 100e3,
            amp_db: -6.0,
            phase_deg: 0.0,
            drift_hz_per_sec: 0.0,
            f_sweep: SweepShape::Off,
            f_from: -400e3,
            f_to: 400e3,
            sweep_period: 10e-3,
            f_step: 10e3,
            f_dwell: 1e-3,
            a_sweep: SweepShape::Off,
            a_from: -40.0,
            a_to: -6.0,
            pri: 1e-3,
            pw: 10e-6,
            edge: EdgeShape::Rect,
            rise: 0.0,
            fall: 0.0,
            pri_pattern: PriPattern::Fixed,
            stagger: vec![1e-3, 1.25e-3],
            jitter_pct: 5.0,
            seed: 1,
            burst_pulses: 0,
            burst_gap: 0.0,
            start_delay: 0.0,
            intra: IntraMod::None,
            chirp_bw: 1e6,
            barker_len: 13,
            play_path: BString::default(),
            play_fp: FormatParams::default(),
            play_rate: 0.0,
            play_start: 0.0,
            play_len: 0.0,
            play_loop: true,
            play_gap: 0.0,
            chain: Vec::new(),
            chain_loops: 0,
            noise: false,
            snr_db: 30.0,
            dc_i: 0.0,
            dc_q: 0.0,
            iq_gain_db: 0.0,
            iq_phase_deg: 0.0,
            linewidth: 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParamCheck {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

impl ParamCheck {
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }
    fn err(&mut self, bad: bool, s: impl Into<String>) {
        if bad {
            self.errors.push(s.into());
        }
    }
    fn warn(&mut self, bad: bool, s: impl Into<String>) {
        if bad {
            self.warnings.push(s.into());
        }
    }
}

/// `std::max`: a NaN in `a` stays, one in `b` does not.
fn cmax(a: f64, b: f64) -> f64 {
    if a < b {
        b
    } else {
        a
    }
}

/// The value of a sweep shape at sample `k` of a period of `period` samples. `step`: the
/// step (Hz) and the dwell (samples) of a stepped sweep.
fn shape_at(s: SweepShape, (from, to): (f64, f64), k: i64, period: i64, (step, dwell): (f64, i64)) -> f64 {
    let u = k as f64 / period as f64;
    match s {
        SweepShape::RampUp => from + (to - from) * u,
        SweepShape::RampDown => to + (from - to) * u,
        SweepShape::Triangle if 2 * k < period => from + (to - from) * 2.0 * u,
        SweepShape::Triangle => to - (to - from) * (2.0 * u - 1.0),
        SweepShape::Stepped => from + (if to >= from { step } else { -step }) * (k / dwell) as f64,
        SweepShape::Off => from,
    }
}

/// `v < limit` in magnitude; false for NaN.
fn inside(v: f64, limit: f64) -> bool {
    v.abs() < limit
}

impl WaveformParams {
    /// The shortest PRI that the pattern can produce.
    pub fn min_pri(&self) -> f64 {
        match self.pri_pattern {
            PriPattern::Stagger => self.stagger.iter().copied().reduce(|a, b| if b < a { b } else { a }).unwrap_or(0.0),
            PriPattern::Jitter => self.pri * (1.0 - self.jitter_pct / 100.0),
            PriPattern::Fixed => self.pri,
        }
    }
    pub fn mean_pri(&self) -> f64 {
        if self.pri_pattern == PriPattern::Stagger && !self.stagger.is_empty() {
            return self.stagger.iter().sum::<f64>() / self.stagger.len() as f64;
        }
        self.pri
    }
    pub fn sweeping(&self) -> bool {
        let off = self.f_sweep == SweepShape::Off && self.a_sweep == SweepShape::Off;
        matches!(self.mode, GenMode::Cw | GenMode::Pulsed) && !off
    }
    /// Stepped sweep: the number of frequencies.
    pub fn sweep_steps(&self) -> i32 {
        if self.f_step > 0.0 {
            1e7f64.min(((self.f_to - self.f_from).abs() / self.f_step + 1e-9).floor() + 1.0) as i32
        } else {
            1
        }
    }
    /// One sweep period, in samples.
    pub fn sweep_samples(&self) -> i64 {
        if self.f_sweep == SweepShape::Stepped {
            return i64::from(self.sweep_steps()).saturating_mul(self.dwell_samples());
        }
        ((self.sweep_period * self.rate).round() as i64).max(2)
    }

    /// Stepped sweep: samples at one frequency.
    pub fn dwell_samples(&self) -> i64 {
        ((self.f_dwell * self.rate).round() as i64).max(1)
    }
    /// The frequency offset (Hz) at sample `k` of a period.
    pub fn sweep_offset_at(&self, k: i64) -> f64 {
        if self.f_sweep == SweepShape::Off {
            return self.offset;
        }
        let step = (self.f_step, self.dwell_samples());
        shape_at(self.f_sweep, (self.f_from, self.f_to), k, self.sweep_samples(), step)
    }
    /// The level (dBFS) at sample `k` of a period.
    pub fn sweep_level_at(&self, k: i64) -> f64 {
        if matches!(self.a_sweep, SweepShape::Off | SweepShape::Stepped) {
            return self.amp_db;
        }
        shape_at(self.a_sweep, (self.a_from, self.a_to), k, self.sweep_samples(), (0.0, 1))
    }
    /// The sample rate of the recording to play.
    pub fn play_file_rate(&self) -> f64 {
        if self.play_rate > 0.0 {
            self.play_rate
        } else {
            self.rate
        }
    }
    /// The playback parameters that load an item of the chain.
    pub fn for_item(&self, c: &ChainItem) -> WaveformParams {
        WaveformParams {
            mode: GenMode::Playback,
            rate: self.rate,
            fc: self.fc,
            play_path: c.path.clone(),
            play_fp: c.fp,
            play_rate: c.file_rate,
            play_start: c.start,
            play_len: c.len,
            offset: c.offset,
            amp_db: c.amp_db,
            ..Default::default()
        }
    }

    /// What is wrong with the parameters, and what is only odd. The conditions
    /// are written so that a NaN is an error, as `!(v > 0)` in C++.
    pub fn check(&self) -> ParamCheck {
        let p = self;
        let mut c = ParamCheck::default();
        let positive = |v: f64| v > 0.0;
        if !positive(p.rate) {
            c.err(true, "Sample rate must be positive");
            return c;
        }
        let nyq = p.rate / 2.0;
        let band = fmt_si(nyq, "Hz", 6);
        let f_sweep = p.sweeping() && p.f_sweep != SweepShape::Off;
        let a_sweep = p.sweeping() && p.a_sweep != SweepShape::Off;
        let stepped = p.f_sweep == SweepShape::Stepped;
        let sample = fmt_si(1.0 / p.rate, "s", 6);
        let level_ok = |db: f64| db <= 0.0;
        c.err(!level_ok(p.amp_db), "Amplitude must be 0 dBFS or less");
        if !f_sweep && p.mode != GenMode::Chain {
            c.err(!inside(p.offset, nyq), format!("Offset must be inside the band (|offset| < {band})"));
        }
        if f_sweep {
            let ok = inside(p.f_from, nyq) && inside(p.f_to, nyq);
            c.err(!ok, format!("The sweep must stay inside the band (|from| and |to| < {band})"));
            c.err(p.f_from == p.f_to, "The sweep needs different From and To frequencies");
            if stepped {
                if positive(p.f_step) {
                    c.err(p.sweep_steps() > 1_000_000, "More than 1000000 steps: use a larger step");
                } else {
                    c.err(true, "The frequency step must be positive");
                }
                let ok = p.f_dwell * p.rate >= 1.0;
                c.err(!ok, format!("Dwell must be at least one sample ({sample})"));
            }
        }
        if a_sweep {
            c.err(p.a_sweep == SweepShape::Stepped, "The level can't be stepped");
            c.err(!(level_ok(p.a_from) && level_ok(p.a_to)), "Sweep levels must be 0 dBFS or less");
            c.err(p.a_from == p.a_to, "The level sweep needs different From and To levels");
        }
        let period_ok = p.sweep_period * p.rate >= 2.0;
        if (f_sweep || a_sweep) && !stepped {
            let two = fmt_si(2.0 / p.rate, "s", 6);
            c.err(!period_ok, format!("The sweep period must be at least 2 samples ({two})"));
        }
        match p.mode {
            GenMode::Cw if p.drift_hz_per_sec != 0.0 => {
                let drift = fmt_si(p.drift_hz_per_sec.abs(), "Hz/s", 6);
                c.warn(f_sweep, "Drift is ignored while the frequency sweeps");
                c.warn(!f_sweep, format!("The tone drifts by {drift} and wraps around at the band edge"));
            }
            GenMode::Cw => {}
            GenMode::Chain => p.check_chain(&mut c, nyq, &band),
            GenMode::Playback => p.check_playback(&mut c, &band),
            GenMode::Pulsed => p.check_pulsed(&mut c, f_sweep, a_sweep, nyq, &sample),
        }
        c.err(p.noise && !p.snr_db.is_finite(), "SNR must be a number");
        c.err(p.dc_i.abs() > 1.0 || p.dc_q.abs() > 1.0, "DC offset must be within full scale (-1 to 1)");
        c.err(p.iq_phase_deg.abs() >= 45.0, "IQ phase error must be within +-45 degrees");
        c.err(p.linewidth < 0.0, "Linewidth can't be negative");

        if c.ok() && p.mode != GenMode::Chain {
            // (the levels of a chain are known only once it is loaded)
            let db = if a_sweep { cmax(p.a_from, p.a_to) } else { p.amp_db };
            let amp = 10f64.powf(db / 20.0);
            let mut peak = amp * cmax(1.0, 10f64.powf(p.iq_gain_db / 20.0)) + cmax(p.dc_i.abs(), p.dc_q.abs());
            if p.noise {
                peak += 3.0 * amp * (10f64.powf(-p.snr_db / 10.0) / 2.0).sqrt();
            }
            c.warn(peak > 1.0, "Peaks exceed full scale: integer file formats and the USRP will clip");
        }
        c
    }

    fn rates_differ_too_much(&self, file_rate: f64) -> bool {
        file_rate / self.rate > 64.0 || self.rate / file_rate > 64.0
    }

    fn check_chain(&self, c: &mut ParamCheck, nyq: f64, band: &str) {
        c.err(self.chain.is_empty(), "Add at least one recording to the chain");
        for (i, x) in self.chain.iter().enumerate() {
            let mut err = |bad, s: &str| c.err(bad, format!("Item {}: {s}", i + 1));
            let rate = if x.file_rate > 0.0 { x.file_rate } else { self.rate };
            err(x.path.is_empty(), "choose a recording");
            err(x.file_rate < 0.0, "the recording's sample rate can't be negative");
            let far = self.rates_differ_too_much(rate); // (never for a negative rate: `rate` is then the output rate)
            err(far, "the recording's rate and the output rate differ by more than 64x");
            err(x.start < 0.0 || x.len < 0.0, "the segment start and length can't be negative");
            err(x.fp.header_bytes < 0, "the header size can't be negative");
            err(!inside(x.offset, nyq), &format!("the offset must be inside the band (|offset| < {band})"));
            let level_ok = x.keep_level || x.amp_db <= 0.0;
            err(!level_ok, "the level must be 0 dBFS or less");
            err(x.repeats < 1, "repeats must be at least 1");
            err(x.gap_after < 0.0, "the gap can't be negative");
        }
        c.err(self.chain_loops < 0, "The loop count can't be negative");
        c.err(self.start_delay < 0.0, "Start delay can't be negative");
    }

    fn check_playback(&self, c: &mut ParamCheck, band: &str) {
        let p = self;
        let rate = if p.play_rate > 0.0 { p.play_rate } else { p.rate };
        c.err(p.play_path.is_empty(), "Choose a recording to play");
        if p.play_rate < 0.0 {
            c.err(true, "The recording's sample rate can't be negative");
        } else if p.rates_differ_too_much(rate) {
            c.err(true, "The recording's rate and the output rate differ by more than 64x");
        } else if rate > p.rate * (1.0 + 1e-9) {
            let (from, to) = (fmt_si(rate, "S/s", 6), fmt_si(p.rate, "S/s", 6));
            c.warn(
                true,
                format!("The recording ({from}) is resampled down to {to}: anything outside +-{band} of its center is filtered out"),
            );
        }
        c.err(p.play_start < 0.0 || p.play_len < 0.0, "The segment start and length can't be negative");
        c.err(p.play_fp.header_bytes < 0, "The header size can't be negative");
        c.err(p.play_gap < 0.0, "The repeat gap can't be negative");
        c.err(p.start_delay < 0.0, "Start delay can't be negative");
    }

    fn check_pulsed(&self, c: &mut ParamCheck, f_sweep: bool, a_sweep: bool, nyq: f64, sample: &str) {
        let p = self;
        let pw = p.pw * p.rate;
        let wide = pw >= 1.0;
        c.err(!wide, format!("Pulse width must be at least one sample ({sample})"));
        if p.pri_pattern == PriPattern::Stagger {
            c.err(p.stagger.is_empty(), "Stagger needs at least one PRI");
            for &v in &p.stagger {
                let positive = v > 0.0;
                c.err(!positive, "Stagger PRIs must be positive");
            }
        }
        let jitter_ok = (0.0..100.0).contains(&p.jitter_pct);
        c.err(p.pri_pattern == PriPattern::Jitter && !jitter_ok, "Jitter must be 0-99 %");
        let min_pri = p.min_pri();
        let fits = (min_pri - p.pw) * p.rate >= 1.0;
        let shortest = match p.pri_pattern {
            PriPattern::Fixed => String::new(),
            _ => format!(" (shortest PRI {})", fmt_si(min_pri, "s", 6)),
        };
        c.err(!fits, format!("PRI must be longer than the pulse width{shortest}"));
        if p.edge != EdgeShape::Rect {
            let short = |t: f64| t > 0.0 && t * p.rate < 2.0;
            if p.rise < 0.0 || p.fall < 0.0 {
                c.err(true, "Rise and fall times can't be negative");
            } else if p.rise + p.fall > p.pw * (1.0 + 1e-9) {
                c.err(true, "Rise + fall must fit inside the pulse width");
            } else {
                let what = "Edges shorter than 2 samples are effectively rectangular at this rate";
                c.warn(short(p.rise) || short(p.fall), what);
            }
        }
        c.err(p.burst_pulses < 0, "Pulses per burst can't be negative");
        c.err(p.burst_gap < 0.0, "Burst gap can't be negative");
        c.err(p.start_delay < 0.0, "Start delay can't be negative");
        if matches!(p.intra, IntraMod::LfmUp | IntraMod::LfmDown | IntraMod::LfmTriangle) {
            let offset = if f_sweep { cmax(p.f_from.abs(), p.f_to.abs()) } else { p.offset.abs() };
            let positive = p.chirp_bw > 0.0;
            c.err(!positive, "Chirp bandwidth must be positive");
            c.warn(positive && offset + p.chirp_bw / 2.0 > nyq, "The chirp runs past the band edge and will alias");
        }
        if (f_sweep || a_sweep) && (p.sweep_samples() as f64) < 2.0 * p.mean_pri() * p.rate {
            let what =
                "The sweep period is shorter than two PRIs: each pulse samples it, so few points of it are heard";
            c.warn(true, what);
        } else {
            let short = p.f_sweep == SweepShape::Stepped && f_sweep && p.f_dwell < p.mean_pri();
            c.warn(short, "The dwell is shorter than the PRI: some steps get no pulse");
        }
        if p.intra == IntraMod::Barker {
            if BARKER_LENGTHS.contains(&p.barker_len) {
                let what = "Barker chips would be shorter than one sample: widen the pulse or use a shorter code";
                c.err(pw / f64::from(p.barker_len) < 1.0, what);
            } else {
                c.err(true, "Barker codes exist only for lengths 2, 3, 4, 5, 7, 11 and 13");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks() {
        let d = WaveformParams::default;
        assert_eq!(d().check(), ParamCheck::default());
        assert!(!WaveformParams { rate: f64::NAN, ..d() }.check().ok());
        assert!(!WaveformParams { offset: 1e6, ..d() }.check().ok());
        assert!(!WaveformParams { amp_db: f64::NAN, ..d() }.check().ok());
        assert!(!WaveformParams { mode: GenMode::Pulsed, pw: 1e-3, ..d() }.check().ok());
        assert!(!WaveformParams { mode: GenMode::Pulsed, intra: IntraMod::Barker, barker_len: 6, ..d() }.check().ok());
        assert!(!WaveformParams { mode: GenMode::Chain, ..d() }.check().ok());
        let clip = WaveformParams { amp_db: 0.0, dc_i: 0.5, ..d() }.check();
        assert!(clip.ok() && clip.warnings.len() == 1);
        let sweep = WaveformParams { f_sweep: SweepShape::Stepped, ..d() };
        assert_eq!((sweep.sweep_steps(), sweep.sweep_samples(), sweep.check().ok()), (81, 81 * 2000, true));
    }
}
