//! The settings as JSON (the session, --suppress).
use bstr::BStr;
use wvt_common::json::{number, quote, Json};

use super::{Method, Params, Range, Rules, FULL_DB};
use crate::detect::DetectParams;
use crate::filter::WindowType;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Settings {
    pub detect: DetectParams,
    pub rules: Rules,
    pub params: Params,
}

type Rule = (&'static str, fn(&mut Rules) -> &mut Range);
const RULES: [Rule; 7] = [
    ("freq_hz", |r| &mut r.freq),
    ("bw_hz", |r| &mut r.bw),
    ("duration_s", |r| &mut r.dur),
    ("power_dbfs", |r| &mut r.power),
    ("snr_db", |r| &mut r.snr),
    ("start_s", |r| &mut r.time),
    ("sk", |r| &mut r.sk),
];

/// Sets `out` from a number member in \[lo, hi\], if it is there.
fn num(o: &Json, key: &str, lo: f64, hi: f64, out: &mut f64) -> Result<(), String> {
    match o.get(key) {
        None => {}
        Some(Json::Number(v)) if *v >= lo && *v <= hi => *out = *v,
        Some(_) => return Err(format!("{key} must be a number from {} to {}", number(lo), number(hi))),
    }
    Ok(())
}
fn nfft(o: &Json, out: &mut usize) -> Result<(), String> {
    let mut v = *out as f64;
    num(o, "nfft", 64.0, 65536.0, &mut v)?;
    if v != v.floor() || !(v as usize).is_power_of_two() {
        return Err("nfft must be a power of two".into());
    }
    *out = v as usize;
    Ok(())
}
fn flag(o: &Json, key: &str, out: &mut bool) -> Result<(), String> {
    match o.get(key) {
        None => {}
        Some(Json::Bool(b)) => *out = *b,
        Some(_) => return Err(format!("{key} must be true or false")),
    }
    Ok(())
}
/// The member `key`, which must be an object if it is there.
fn object<'a>(v: &'a Json, key: &str) -> Result<Option<&'a Json>, String> {
    match v.get(key) {
        Some(o) if !o.is_object() => Err(format!("{key} must be an object")),
        o => Ok(o),
    }
}

impl Settings {
    /// `{"detect": {...}, "rules": {"freq_hz": {"lo": .., "hi": ..}, ...},
    /// "attenuation_db": .., ...}`: a rule that is off is left out.
    pub fn to_json(&self) -> String {
        let (d, p) = (&self.detect, &self.params);
        let mut rules = self.rules;
        let rules: Vec<String> = RULES
            .iter()
            .filter_map(|(key, get)| {
                let g = get(&mut rules);
                g.on.then(|| format!("\"{key}\": {{\"lo\": {}, \"hi\": {}}}", number(g.lo), number(g.hi)))
            })
            .collect();
        let detect = format!(
            "\"nfft\": {}, \"window\": {}, \"resolution_s\": {}, \"auto\": {}, \"threshold_db\": {}, \"gap_s\": {}, \
             \"gap_hz\": {}, \"min_bw_hz\": {}, \"min_duration_s\": {}",
            d.nfft,
            quote(d.window.name()),
            number(d.resolution_s),
            d.auto_threshold,
            number(d.threshold_db),
            number(d.gap_s),
            number(d.gap_hz),
            number(d.min_bw_hz),
            number(d.min_dur_s)
        );
        let full = p.attenuation_db >= FULL_DB || p.attenuation_db < 0.0;
        format!(
            "{{\"detect\": {{{detect}}}, \"rules\": {{{}}}, \"attenuation_db\": {}, \"margin_s\": {}, \
             \"margin_hz\": {}, \"ramp_s\": {}, \"ramp_hz\": {}, \"noise_fill\": {}, \"nfft\": {}, \"method\": \"{}\", \
             \"shaped\": {}, \"interpolate\": {}}}",
            rules.join(", "),
            if full { "\"full\"".into() } else { number(p.attenuation_db) },
            number(p.margin_s),
            number(p.margin_hz),
            number(p.ramp_s),
            number(p.ramp_hz),
            p.noise_fill,
            if p.nfft > 0 { p.nfft.to_string() } else { "\"auto\"".into() },
            p.method.name(),
            p.shaped,
            p.interpolate
        )
    }

    /// These settings with those in `v`. A key that is missing keeps its value; a
    /// rule that is missing is off.
    pub fn with_json(&self, v: &Json) -> Result<Settings, String> {
        if !v.is_object() {
            return Err("the suppression settings are not a JSON object".into());
        }
        let mut s = Settings { rules: Rules::default(), ..self.clone() };
        let (d, p) = (&mut s.detect, &mut s.params);
        if let Some(o) = object(v, "detect")? {
            nfft(o, &mut d.nfft)?;
            num(o, "resolution_s", 0.0, 1e6, &mut d.resolution_s)?;
            flag(o, "auto", &mut d.auto_threshold)?;
            num(o, "threshold_db", -300.0, 300.0, &mut d.threshold_db)?;
            num(o, "gap_s", 0.0, 1e6, &mut d.gap_s)?;
            num(o, "gap_hz", 0.0, 1e12, &mut d.gap_hz)?;
            num(o, "min_bw_hz", 0.0, 1e12, &mut d.min_bw_hz)?;
            num(o, "min_duration_s", 0.0, 1e6, &mut d.min_dur_s)?;
            if let Some(w) = o.get("window") {
                d.window = WindowType::ALL
                    .into_iter()
                    .find(|t| w.as_str() == Some(BStr::new(t.name())))
                    .ok_or("detect.window is not a window name")?;
            }
        }
        if let Some(Json::Object(members)) = object(v, "rules")? {
            for (key, value) in members {
                let Some((_, get)) = RULES.iter().find(|(k, _)| key == k) else {
                    return Err(format!(
                        "unknown rule '{key}' (freq_hz, bw_hz, duration_s, power_dbfs, snr_db, start_s)"
                    ));
                };
                if !value.is_object() {
                    return Err(format!("rule {key} must be {{\"lo\": number, \"hi\": number}}"));
                }
                let mut g = Range::new(-1e300, 1e300);
                num(value, "lo", -1e300, 1e300, &mut g.lo)
                    .and_then(|()| num(value, "hi", -1e300, 1e300, &mut g.hi))
                    .map_err(|e| format!("rule {key}: {e}"))?;
                if g.hi < g.lo {
                    return Err(format!("rule {key}: hi is below lo"));
                }
                *get(&mut s.rules) = g;
            }
        }
        match v.get("attenuation_db") {
            Some(Json::String(t)) if t == "full" => p.attenuation_db = FULL_DB,
            _ => num(v, "attenuation_db", 0.0, FULL_DB, &mut p.attenuation_db)
                .map_err(|_| "attenuation_db must be \"full\" or a number from 0 to 200")?,
        }
        num(v, "margin_s", 0.0, 1e6, &mut p.margin_s)?;
        num(v, "margin_hz", 0.0, 1e12, &mut p.margin_hz)?;
        num(v, "ramp_s", 0.0, 1e6, &mut p.ramp_s)?;
        num(v, "ramp_hz", 0.0, 1e12, &mut p.ramp_hz)?;
        flag(v, "noise_fill", &mut p.noise_fill)?;
        flag(v, "shaped", &mut p.shaped)?;
        flag(v, "interpolate", &mut p.interpolate)?;
        match v.get("nfft") {
            None => {}
            Some(Json::String(t)) if t == "auto" => p.nfft = 0,
            Some(Json::Number(n)) if *n == 0.0 => p.nfft = 0,
            Some(Json::String(_)) => return Err("nfft must be \"auto\" or a power of two from 64 to 65536".into()),
            Some(_) => nfft(v, &mut p.nfft)?,
        }
        if let Some(m) = v.get("method") {
            p.method = Method::ALL
                .into_iter()
                .find(|k| m.as_str() == Some(BStr::new(k.name())))
                .ok_or("method must be \"fixed\", \"adaptive\" or \"cancel\"")?;
        }
        Ok(s)
    }
}
