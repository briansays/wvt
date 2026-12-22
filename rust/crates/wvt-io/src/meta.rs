//! What a file says about its samples: a SigMF sidecar, a BLUE header, a name
//! in the gqrx style, or the extension.
use crate::bluefile::{self as blue, Header};
use crate::format::{parse_format_name, FormatParams, SampleFormat};
use bstr::{BString, ByteSlice};
use regex::bytes::Regex;
use std::sync::LazyLock;
use wvt_common::json::{self, Json};
use wvt_common::num::{fmt_g, is_space, strtod};
use wvt_common::{log_debug, log_warn, os, time};

/// A SigMF annotation (issue #121): a time span, and as an option a frequency band.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SigmfAnnotation {
    /// core:sample_start
    pub start: i64,
    /// core:sample_count; `None` = a point in time
    pub count: Option<i64>,
    /// core:freq_lower_edge and core:freq_upper_edge, Hz
    pub band: Option<(f64, f64)>,
    pub label: BString,
    pub comment: BString,
    pub generator: BString,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct FileMeta {
    /// The file to open (x.sigmf-meta -> x.sigmf-data).
    pub data_path: BString,
    /// The format and whether it is big-endian.
    pub format: Option<(SampleFormat, bool)>,
    pub rate: Option<f64>,
    pub fc: Option<f64>,
    /// Time of the first sample, seconds since 1970; 0 = unknown.
    pub start_time: f64,
    /// Bytes before the first sample (a BLUE header).
    pub header_bytes: i64,
    /// For people: where this came from.
    pub source: String,
    /// A SigMF datatype that wvt cannot read ("ri16_le"); empty = none.
    pub bad_type: BString,
    /// Why wvt cannot read the samples; empty = none.
    pub unreadable: String,
    /// By `start`, at most [`MAX_ANNOTATIONS`].
    pub annotations: Vec<SigmfAnnotation>,
    pub annotations_dropped: usize,
}

pub const MAX_ANNOTATIONS: usize = 1_000_000;

impl FileMeta {
    /// Sets the format, byte order and header size that were found; the rest of `fp` stays.
    pub fn apply(&self, fp: &mut FormatParams) {
        if let Some((fmt, big_endian)) = self.format {
            fp.fmt = fmt;
            fp.big_endian = big_endian;
        }
        fp.header_bytes = self.header_bytes;
    }

    /// An error if wvt cannot read these samples (issue #44): reading them as cf32 would show noise.
    pub fn readable(&self) -> Result<(), String> {
        if !self.unreadable.is_empty() {
            return Err(format!("{}: {}", self.data_path, self.unreadable));
        }
        if self.bad_type.is_empty() {
            return Ok(());
        }
        Err(format!(
            "{}: SigMF datatype '{}' is not supported (wvt reads complex cf64, cf32, ci32, ci16, ci8 and cu8, _le or _be)",
            self.data_path, self.bad_type
        ))
    }
}

/// "2026-10-20T13:50:22.125Z" (SigMF core:datetime, UTC) -> seconds since 1970; 0 when it does not parse.
pub fn parse_iso_time(s: &[u8]) -> f64 {
    fn parse(s: &[u8]) -> Option<f64> {
        // As sscanf("%d-%d-%dT%d:%d:%lf") reads it: white space and a sign may come before each number.
        let mut i = 0;
        let mut f = [0i64; 5];
        for (v, sep) in f.iter_mut().zip(b"--T::") {
            while i < s.len() && is_space(s[i]) {
                i += 1;
            }
            let negative = s.get(i) == Some(&b'-');
            i += usize::from(matches!(s.get(i), Some(b'-' | b'+')));
            let start = i;
            while let Some(d) = s.get(i).filter(|c| c.is_ascii_digit()) {
                *v = v.saturating_mul(10).saturating_add(i64::from(d - b'0'));
                i += 1;
            }
            if i == start || s.get(i) != Some(sep) {
                return None;
            }
            i += 1;
            // Too long for an int only gives a wrong time.
            *v = i64::from((if negative { -*v } else { *v }) as i32);
        }
        let (sec, _) = strtod(&s[i..])?;
        let t = time::from_utc(f[0], f[1], f[2], f[3], f[4], 0);
        Some(if t == -1 { 0.0 } else { t as f64 + sec })
    }
    let end = s.find_byte(0).unwrap_or(s.len());
    parse(&s[..end]).unwrap_or(0.0)
}

/// An annotation without a whole core:sample_start is skipped; a count or
/// band edge that is not a number is left out.
fn read_annotations(meta: &Json, g: &mut FileMeta) {
    const MAX_SAMPLE: i64 = 1 << 62; // i64::MAX as a double rounds up out of range
    let Some(anns) = meta.get("annotations").and_then(Json::as_array) else { return };
    let mut bad = 0;
    for a in anns {
        let start = a.integer("core:sample_start", 0, MAX_SAMPLE, -1).filter(|&s| s >= 0);
        let (true, Some(start)) = (a.is_object(), start) else {
            bad += 1;
            continue;
        };
        if g.annotations.len() >= MAX_ANNOTATIONS {
            g.annotations_dropped += 1;
            continue;
        }
        let edge = |key| a.get(key).and_then(Json::as_f64);
        g.annotations.push(SigmfAnnotation {
            start,
            count: a.integer("core:sample_count", 0, MAX_SAMPLE, -1).filter(|&n| n >= 0),
            band: edge("core:freq_lower_edge")
                .zip(edge("core:freq_upper_edge"))
                .map(|(lo, hi)| (lo.min(hi), lo.max(hi))),
            label: a.string("core:label"),
            comment: a.string("core:comment"),
            generator: a.string("core:generator"),
        });
    }
    g.annotations.sort_by_key(|a| a.start); // stable
    if bad > 0 {
        log_warn!("file", "SigMF metadata: {bad} annotations without a valid core:sample_start were skipped");
    }
    if g.annotations_dropped > 0 {
        let n = g.annotations_dropped;
        log_warn!("file", "SigMF metadata: {n} annotations over {MAX_ANNOTATIONS} were not read");
    }
}

/// SigMF puts the datatype and the rate in "global", the frequency and the
/// time in each capture; the first capture describes sample 0. A key in the
/// other place is accepted too.
fn read_sigmf(meta: &Json, meta_path: &[u8], g: &mut FileMeta) {
    let cap0 = meta.get("captures").and_then(Json::as_array).and_then(|c| c.first());
    let places = [meta.get("global"), cap0];
    let text = |key: &str| places.into_iter().flatten().find_map(|o| o.get(key)?.as_str());
    let number = |key: &str| places.into_iter().flatten().find_map(|o| o.get(key)?.as_f64());
    if let Some(t) = text("core:datatype") {
        // Only complex types: wvt has no real-sample formats (ri16_le, rf32_le, ...).
        g.format = parse_format_name(t).filter(|_| matches!(t.first(), Some(b'c' | b'C')));
        if g.format.is_none() {
            g.bad_type = t.into();
        }
    }
    g.rate = number("core:sample_rate").filter(|&r| r > 0.0);
    g.fc = number("core:frequency");
    g.start_time = text("core:datetime").map_or(0.0, |t| parse_iso_time(t));
    read_annotations(meta, g);
    g.source = "SigMF metadata".into();
    if g.format.is_none() && g.bad_type.is_empty() {
        log_warn!("file", "SigMF metadata {} has no core:datatype; reading it as cf32", meta_path.as_bstr());
        g.source += " (no datatype: cf32 assumed)";
    }
}

/// A BLUE file (issue #133): everything comes from its header and keywords.
fn read_blue(h: &Header, g: &mut FileMeta) {
    let kind = h.kind;
    g.source = "BLUE header".into();
    g.header_bytes = h.data_start as i64;
    if h.detached != 0 {
        g.unreadable = "detached BLUE header (the samples are in another file)".into();
    } else if kind / 1000 != 1 && !h.framed() {
        g.unreadable = format!("BLUE type {kind} is not supported (wvt reads types 1000 and 2000)");
    } else if h.framed() && h.xunits != blue::UNITS_NONE && h.xunits != blue::UNITS_TIME {
        let along =
            if h.xunits == blue::UNITS_HZ { "frequency (spectra)".into() } else { format!("units {}", h.xunits) };
        g.unreadable = format!("BLUE type {kind} frames along {along}, not time: they are not IQ samples");
    } else if h.framed() && h.subsize <= 0 {
        g.unreadable = format!("BLUE type {kind} without a frame size (subsize {})", h.subsize);
    } else if let Some(f) = blue::sample_format(h.format) {
        g.format = Some((f, h.data_big_endian));
    } else {
        g.unreadable =
            format!("BLUE format '{}' is not supported (wvt reads complex CB, CI, CL, CF and CD)", h.format.as_bstr());
    }
    if matches!(h.xunits, blue::UNITS_NONE | blue::UNITS_TIME) && h.xdelta.is_finite() && h.xdelta > 0.0 {
        g.rate = Some(1.0 / h.xdelta);
    }
    // Type 2000 of time samples: the frames are read one after the other, as
    // one stream. That is exact when each frame starts where the last ended.
    if g.unreadable.is_empty() && h.framed() {
        g.source = format!("BLUE header (type {kind}, {}-sample frames)", h.subsize);
        let span = f64::from(h.subsize) * h.xdelta; // the time that the samples of one frame cover
        let ydelta_ok = h.yunits == blue::UNITS_TIME && h.ydelta.is_finite() && h.ydelta > 0.0;
        if g.rate.is_some() && ydelta_ok && (h.ydelta - span).abs() > 1e-6 * span {
            let what = if h.ydelta > span { "gaps between them are" } else { "overlaps are" };
            let note = format!(
                "frames start every {} s but hold {} s of samples: the {what} not shown",
                fmt_g(h.ydelta, 6),
                fmt_g(span, 6)
            );
            log_warn!("file", "BLUE type {kind}: {note}");
            g.source += &format!(": {note}");
        }
    }
    let number = |tag: &str| h.find(tag).and_then(blue::Keyword::as_number);
    g.fc = ["RF_FREQ", "COL_RF", "CHAN_RF"].into_iter().find_map(number);
    if h.timecode > 0.0 {
        let frac = number("TC_PREC").filter(|f| f.abs() < 1.0).unwrap_or(0.0);
        g.start_time = (h.timecode + blue::EPOCH_1950 + frac).max(0.0);
    }
}

/// gqrx_YYYYMMDD_HHMMSS_<fc>_<rate>_fc.raw
static GQRX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i-u)gqrx_\d{8}_\d{6}_(\d+)_(\d+)_fc\.raw").expect("a valid pattern"));
/// Hints in a name: "capture_2.4MSps_915MHz.cs16"
static RATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?-u)(\d+(?:\.\d+)?)\s*([kKmMgG]?)\s*(?:sps|SPS|Sps|S/s|msps|Msps|MSps|ksps|kSps)")
        .expect("a valid pattern")
});
static FC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?-u)(\d+(?:\.\d+)?)\s*([kKmMgG])[hH][zZ]").expect("a valid pattern"));

fn guess_from_name(path: &[u8], g: &mut FileMeta) {
    let base = os::base_name(path);
    let value = |m: &[u8]| strtod(m).map_or(0.0, |v| v.0);
    if let Some(m) = GQRX.captures(base) {
        g.fc = Some(value(&m[1]));
        g.rate = Some(value(&m[2]));
        g.format = Some((SampleFormat::Cf32, false));
        g.source = "gqrx filename".into();
        return;
    }
    let hint = |re: &Regex| {
        re.captures(base).map(|m| {
            value(&m[1])
                * match &m[2] {
                    b"k" | b"K" => 1e3,
                    b"m" | b"M" => 1e6,
                    b"g" | b"G" => 1e9,
                    _ => 1.0,
                }
        })
    };
    g.rate = hint(&RATE).filter(|&r| r > 0.0);
    g.fc = hint(&FC);
    if let Some(dot) = base.rfind_byte(b'.') {
        use SampleFormat::*;
        let fmt = match &base[dot + 1..].to_ascii_lowercase()[..] {
            b"cu8" | b"u8" => Some(Cu8),
            b"cs8" | b"ci8" | b"s8" | b"sc8" => Some(Ci8),
            b"cs16" | b"ci16" | b"sc16" | b"s16" => Some(Ci16),
            b"cs32" | b"ci32" | b"sc32" => Some(Ci32),
            b"cf32" | b"fc32" | b"cfile" | b"raw" | b"iq" | b"bin" | b"dat" => Some(Cf32),
            b"cf64" | b"fc64" => Some(Cf64),
            _ => None,
        };
        g.format = fmt.map(|f| (f, false));
    }
    let hints = g.rate.is_some() || g.fc.is_some();
    g.source = match (g.format.is_some(), hints) {
        (true, true) => "file name and extension",
        (true, false) => "file extension",
        (false, true) => "file name",
        (false, false) => "",
    }
    .into();
}

fn guess(path: &[u8]) -> FileMeta {
    let mut g = FileMeta { data_path: path.into(), ..FileMeta::default() };
    let lower = path.to_ascii_lowercase();
    let stem = &path[..path.len().saturating_sub(4)];
    let mut meta_path = None;
    if lower.ends_with(b".sigmf-meta") {
        meta_path = Some(path.to_vec());
        g.data_path = [stem, b"data"].concat().into();
    } else if lower.ends_with(b".sigmf-data") {
        meta_path = Some([stem, b"meta"].concat());
    }
    if let Some(meta_path) = meta_path {
        let name = meta_path.as_bstr();
        match std::fs::read(os::to_path(&meta_path)) {
            Err(_) => log_debug!("file", "cannot read SigMF metadata {name}; guessing from the name"),
            Ok(text) => match json::parse(&text) {
                Ok(meta) => {
                    read_sigmf(&meta, &meta_path, &mut g);
                    return g;
                }
                Err(e) => log_warn!("file", "SigMF metadata {name} is not valid JSON ({e}); guessing from the name"),
            },
        }
    }
    // BLUE is recognized by its header, whatever the extension.
    match Header::read_file(path) {
        Ok(h) => read_blue(&h, &mut g),
        Err(e) if e.starts_with("BLUE") => {
            g.unreadable = e;
            g.source = "BLUE header".into();
        }
        Err(_) => guess_from_name(path, &mut g),
    }
    g
}

pub fn guess_meta(path: &[u8]) -> FileMeta {
    let g = guess(path);
    log_debug!(
        "file",
        "{}: format {}, rate {}, fc {} (from {})",
        path.as_bstr(),
        g.format.map_or("?", |f| f.0.name()),
        g.rate.map_or("?".into(), |r| fmt_g(r, 9) + " S/s"),
        g.fc.map_or("?".into(), |f| fmt_g(f, 12) + " Hz"),
        if g.source.is_empty() { "nothing" } else { &g.source }
    );
    g
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_time() {
        assert_eq!(parse_iso_time(b"2026-01-01T01:02:03.250Z"), 1767225600.0 + 3723.25);
        assert_eq!(parse_iso_time(b"1970-01-01T00:00:00"), 0.0);
        assert_eq!(parse_iso_time(b"2026-01-01"), 0.0);
        assert_eq!(parse_iso_time(b""), 0.0);
    }

    #[test]
    fn names() {
        let g = guess_meta(b"/none/gqrx_20261020_135022_100000000_2400000_fc.raw");
        assert_eq!((g.fc, g.rate, g.source.as_str()), (Some(100e6), Some(2.4e6), "gqrx filename"));
        let g = guess_meta(b"/none/capture_2.4MSps_915MHz.cs16");
        assert_eq!((g.fc, g.rate, g.format), (Some(915e6), Some(2.4e6), Some((SampleFormat::Ci16, false))));
        assert_eq!(g.source, "file name and extension");
        let g = guess_meta(b"/none/x_250kSps");
        assert_eq!((g.rate, g.format, g.source.as_str()), (Some(250e3), None, "file name"));
        assert_eq!(guess_meta(b"/none/x").source, "");
    }
}
