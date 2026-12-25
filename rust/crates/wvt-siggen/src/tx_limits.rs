//! Limits for the transmitter (issue #49): --tx-max-gain and --tx-allow, the environment
//! and the configuration file. The command line and the window both obey them.
use bstr::{BString, ByteSlice};
use wvt_common::num::{fmt_f, fmt_si, parse_si};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TxLimits {
    /// dB; `None` = only the range of the device.
    pub max_gain: Option<f64>,
    /// Bands (Hz); empty = any frequency.
    pub allow: Vec<(f64, f64)>,
    /// The bands of two sources do not overlap: no frequency is allowed.
    pub none: bool,
}

/// "LO:HI[,LO:HI...]" with SI suffixes, "902M:928M,2.4G:2.4835G".
pub fn parse_bands(s: &[u8]) -> Result<Vec<(f64, f64)>, String> {
    let band = |item: &[u8]| {
        let (lo, hi) = item.split_once_str(":")?;
        let (lo, hi) = (parse_si(lo)?, parse_si(hi)?);
        (lo >= 0.0 && hi > lo).then_some((lo, hi))
    };
    let bad = |item: &[u8]| format!("bad band '{}': want LO:HI with LO < HI, e.g. 902M:928M", item.to_str_lossy());
    s.split_str(",").map(|item| band(item).ok_or_else(|| bad(item))).collect()
}

fn band_text((lo, hi): (f64, f64)) -> String {
    format!("{} to {}", fmt_si(lo, "Hz", 9), fmt_si(hi, "Hz", 9))
}
fn bands_text(all: &[(f64, f64)]) -> String {
    all.iter().map(|&b| band_text(b)).collect::<Vec<_>>().join(", ")
}

impl TxLimits {
    pub fn any(&self) -> bool {
        self.max_gain.is_some() || !self.allow.is_empty() || self.none
    }
    /// The stricter of two sources (issue #88: each one only adds limits): the lower gain,
    /// and only the frequencies that both allow.
    pub fn strictest(&self, b: &TxLimits) -> TxLimits {
        let a = self;
        let max_gain = match (a.max_gain, b.max_gain) {
            (Some(x), Some(y)) => Some(x.min(y)),
            (x, y) => x.or(y),
        };
        let mut none = a.none || b.none;
        let allow = if a.allow.is_empty() || b.allow.is_empty() {
            [&a.allow[..], &b.allow[..]].concat()
        } else {
            let pairs = a.allow.iter().flat_map(|x| b.allow.iter().map(move |y| (x.0.max(y.0), x.1.min(y.1))));
            let both: Vec<_> = pairs.filter(|(lo, hi)| hi > lo).collect();
            none |= both.is_empty();
            both
        };
        TxLimits { max_gain, allow: if none { Vec::new() } else { allow }, none }
    }
    /// Adds WVT_TX_MAX_GAIN and WVT_TX_ALLOW from `var` (the environment).
    pub fn add_env(&mut self, var: impl Fn(&str) -> Option<BString>) -> Result<(), String> {
        let var = |name| var(name).filter(|v| !v.is_empty());
        if let Some(v) = var("WVT_TX_MAX_GAIN") {
            let gain = parse_si(&v).ok_or_else(|| format!("WVT_TX_MAX_GAIN: bad value '{v}'"))?;
            self.max_gain = Some(gain);
        }
        if let Some(v) = var("WVT_TX_ALLOW") {
            self.allow = parse_bands(&v).map_err(|e| format!("WVT_TX_ALLOW: {e}"))?;
        }
        Ok(())
    }
    /// The transmitter can send anything in fc +- rate/2: all of it must be in one band.
    pub fn check_freq(&self, fc: f64, rate: f64) -> Result<(), String> {
        if self.none {
            return Err("no frequency is allowed: the allowed bands of the configuration file, WVT_TX_ALLOW and \
                        --tx-allow do not overlap"
                .into());
        }
        let (lo, hi) = (fc - rate / 2.0, fc + rate / 2.0);
        if self.allow.is_empty() || self.allow.iter().any(|b| lo >= b.0 - 1.0 && hi <= b.1 + 1.0) {
            return Ok(());
        }
        Err(format!(
            "the transmit band {} (center {} +- rate/2) is not inside an allowed band ({}; --tx-allow, WVT_TX_ALLOW \
             or tx.allow)",
            band_text((lo, hi)),
            fmt_si(fc, "Hz", 9),
            bands_text(&self.allow)
        ))
    }
    pub fn check_gain(&self, db: f64) -> Result<(), String> {
        match self.max_gain {
            Some(max) if !(db <= max + 1e-9) => Err(format!(
                "transmit gain {} dB is above the limit of {} dB (--tx-max-gain, WVT_TX_MAX_GAIN or tx.max_gain_db)",
                fmt_f(db, 2),
                fmt_f(max, 2)
            )),
            _ => Ok(()),
        }
    }
}
/// "max gain 30.00 dB; 902 MHz to 928 MHz", or "none".
impl std::fmt::Display for TxLimits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let gain = self.max_gain.map(|g| format!("max gain {} dB", fmt_f(g, 2)));
        let bands = (!self.allow.is_empty()).then(|| bands_text(&self.allow));
        let none = self.none.then(|| "no frequency (the allowed bands do not overlap)".to_string());
        let all: Vec<String> = [gain, bands, none].into_iter().flatten().collect();
        f.write_str(if all.is_empty() { "none" } else { "" })?;
        f.write_str(&all.join("; "))
    }
}
