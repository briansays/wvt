//! The settings as text: --analyze-opt KEY=VALUE.
use wvt_common::num::{fmt_g, parse_si};

use super::*;
use crate::filter::WindowType;

pub const OPTION_HELP: &str = "\
nfft=N  window=rect|hann|hamming|blackman|bh|flattop  overlap=PCT  band=LO:HI (Hz)
density=0|1  density-step=DB
max-samples=N  bins=N  carrier=none|mean|power|HZ  power=2|4|8  threshold=X
hysteresis=DB  min-width=S  smooth=N  absolute=0|1  template=T0:T1  search=T0:T1
method=envelope|envchange|frequency  rate=BD  t0=S  trace=i|q|am|fm|pm  np=N  blocks=N
mode=ook|fsk|bpsk|qpsk  differential=0|1  loop=G  table=0|1
resolution=S  gap-time=S  gap-freq=HZ  min-bw=HZ  min-duration=S
per-decade=N  offsets=HZ:HZ
reference=mean|pulse|template  ref-pulse=N  pulses=N  pulse-db=DB  range-window=W  doppler-window=W
remove-zero=0|1  delays=LO:HI (s)  range-db=DB
the window: cursors=0|1  bits=text|hex|raster";

const WINDOWS: [&str; 6] = ["rect", "hann", "hamming", "blackman", "bh", "flattop"];

struct Value<'a> {
    key: &'a str,
    text: &'a str,
}
impl Value<'_> {
    fn number(&self) -> Option<f64> {
        parse_si(self.text.as_bytes()).filter(|v| v.is_finite())
    }
    fn within(&self, lo: f64, hi: f64) -> Result<f64, String> {
        self.number().filter(|v| (lo..=hi).contains(v)).ok_or_else(|| {
            let (key, text) = (self.key, self.text);
            format!("{key} wants a number from {} to {} (got '{text}')", fmt_g(lo, 6), fmt_g(hi, 6))
        })
    }
    fn range(&self) -> Result<(f64, f64), String> {
        let ends = self.text.split_once(':');
        let ends = ends.and_then(|(a, b)| parse_si(a.as_bytes()).zip(parse_si(b.as_bytes())));
        let bad = || format!("{} wants LO:HI with HI after LO (got '{}')", self.key, self.text);
        ends.filter(|(a, b)| b > a).ok_or_else(bad)
    }
    /// A range that does not start under 0.
    fn positive_range(&self, zero: &str) -> Result<(f64, f64), String> {
        let r = self.range()?;
        if r.0 < 0.0 {
            return Err(format!("{} wants {zero} or more (got '{}')", self.key, self.text));
        }
        Ok(r)
    }
    fn pick<T: Copy>(&self, names: &[&str], all: &[T]) -> Result<T, String> {
        let at = names.iter().position(|n| *n == self.text);
        at.map(|i| all[i]).ok_or_else(|| format!("{}: unknown value '{}'", self.key, self.text))
    }
    fn window(&self) -> Result<WindowType, String> {
        self.pick(&WINDOWS, &WindowType::ALL)
    }
}

impl AnaReq {
    /// Sets one setting (times in seconds of file time, at the rate of the source).
    /// `OPTION_HELP` lists the keys.
    pub fn set_option(&mut self, key: &str, text: &str) -> Result<(), String> {
        let v = Value { key, text };
        let fs = self.reg.src.fs;
        let samples = |(a, b): (f64, f64)| ((a * fs).round() as i64, (b * fs).round() as i64);
        match key {
            "nfft" => {
                let n = next_pow2(v.within(64.0, f64::from(1 << 20))? as i64);
                (self.measure.nfft, self.spectrum.nfft) = (n as i64, n as i64);
                self.detect.nfft = n.min(1 << 16);
            }
            "window" => {
                let w = v.window()?;
                (self.measure.window, self.spectrum.window, self.detect.window) = (w, w, w);
            }
            "overlap" => self.spectrum.overlap = v.within(0.0, 95.0)? / 100.0,
            "density" => self.spectrum.density = v.within(0.0, 1.0)? != 0.0,
            "density-step" => self.spectrum.density_step_db = v.within(0.1, 10.0)?,
            "band" => self.spectrum.band = Some(v.range()?),
            "max-samples" => self.reg.max_samples = v.within(1e4, 256e6)? as i64,
            "bins" => {
                self.hist.bins = v.within(10.0, 4096.0)? as i64;
                self.cons.bins = self.hist.bins.min(512);
            }
            "carrier" => {
                self.cons.carrier = match (text, v.number()) {
                    ("none", _) => CarrierFix::None,
                    ("mean", _) => CarrierFix::MeanFreq,
                    ("power", _) => CarrierFix::PowerN,
                    (_, Some(hz)) => {
                        self.cons.manual_hz = hz;
                        CarrierFix::Manual
                    }
                    _ => return Err(format!("carrier wants none, mean, power or a frequency (got '{text}')")),
                }
            }
            "power" => {
                let p = v.number().filter(|v| [2.0, 4.0, 8.0].contains(v)).ok_or("power wants 2, 4 or 8")?;
                (self.cons.power, self.sym.power) = (p as i32, p as i32);
            }
            "threshold" => {
                let t = v.within(-300.0, 1e12)?;
                (self.pulse.threshold_db, self.detect.threshold_db) = (t, t);
                self.corr.threshold = t.clamp(0.05, 1.0);
                (self.digital.auto_threshold, self.digital.threshold) = (false, t);
            }
            "absolute" => (self.pulse.auto_threshold, self.detect.auto_threshold) = (text == "0", text == "0"),
            "hysteresis" => self.pulse.hysteresis_db = v.within(0.0, 60.0)?,
            "min-width" => self.pulse.min_width_s = v.within(0.0, 1e6)?,
            "smooth" => self.pulse.smooth = v.within(1.0, 65536.0)? as usize,
            "template" => {
                let t = samples(v.range()?);
                self.corr.search = true;
                (self.corr.template, self.rdop.template) = (t, t);
                self.rdop.reference = RdRef::Template;
            }
            "reference" => self.rdop.reference = v.pick(&RdRef::ALL.map(RdRef::name), &RdRef::ALL)?,
            "ref-pulse" => {
                self.rdop.ref_pulse = v.within(0.0, 4095.0)? as usize;
                self.rdop.reference = RdRef::Pulse;
            }
            "pulses" => self.rdop.pulses = v.within(4.0, 4096.0)? as usize,
            "pulse-db" => self.rdop.pulse_db = v.within(0.0, 200.0)?,
            "range-window" => self.rdop.range_window = v.window()?,
            "doppler-window" => self.rdop.doppler_window = v.window()?,
            "remove-zero" => self.rdop.remove_zero = text != "0",
            "delays" => self.rdop.delays = v.positive_range("0 s")?,
            "range-db" => self.rdop.range_db = v.within(3.0, 200.0)?,
            "search" => self.corr.range = samples(v.range()?),
            "method" => self.sym.method = v.pick(&["envelope", "envchange", "frequency"], &SymMethod::ALL)?,
            "rate" => {
                let r = v.within(0.0, 1e12)?;
                (self.sym.rate, self.digital.rate) = (r, r);
            }
            "t0" => self.sym.t0 = Some(v.within(-1e12, 1e12)?),
            "trace" => self.sym.trace = v.pick(&["i", "q", "am", "fm", "pm"], &SymTrace::ALL)?,
            "np" => self.cyclo.np = next_pow2(v.within(16.0, 256.0)? as i64) as i64,
            "blocks" => self.cyclo.max_p = next_pow2(v.within(16.0, 8192.0)? as i64) as i64,
            "per-decade" => self.phase.per_decade = v.within(5.0, 100.0)? as i64,
            "offsets" => self.phase.integrate = v.positive_range("0 Hz")?,
            "mode" => self.digital.mode = v.pick(&["ook", "fsk", "bpsk", "qpsk"], &DemodMode::ALL)?,
            "table" => self.digital.table = v.within(0.0, 1.0)? != 0.0,
            "differential" => self.digital.differential = text != "0",
            "loop" => self.digital.loop_gain = v.within(0.0, 0.5)?,
            "resolution" => self.detect.resolution_s = v.within(0.0, 1e6)?,
            "gap-time" => self.detect.gap_s = v.within(0.0, 1e6)?,
            "gap-freq" => self.detect.gap_hz = v.within(0.0, 1e12)?,
            "min-bw" => self.detect.min_bw_hz = v.within(0.0, 1e12)?,
            "min-duration" => self.detect.min_dur_s = v.within(0.0, 1e6)?,
            _ => return Err(format!("unknown --analyze-opt key '{key}'")),
        }
        Ok(())
    }
    /// "key=value,key=value". The ones before a bad one are set.
    pub fn set_options(&mut self, list: &str) -> Result<(), String> {
        for kv in list.split(',').filter(|s| !s.is_empty()) {
            let (key, value) =
                kv.split_once('=').ok_or_else(|| format!("--analyze-opt wants KEY=VALUE (got '{kv}')"))?;
            self.set_option(key, value)?;
        }
        Ok(())
    }
}
