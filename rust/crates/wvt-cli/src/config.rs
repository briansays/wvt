//! The configuration file: one "key = value" per line, "#" comments. A table of keys
//! drives the parse; each key has a type, a help line and the field that it sets. The file
//! changes the built-in defaults; the environment and the options change them after it.
//!
//! The keys of the window are here too: --write-config and --show-config give all of them.
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::sync::LazyLock;

use bstr::{BStr, BString, ByteSlice, ByteVec};
use wvt_common::num::{fmt_g, is_space, strtod};
use wvt_common::os::{self, expand_home};
use wvt_dsp::filter::WindowType;
use wvt_io::container::{BlueLayout, FileContainer};
use wvt_io::format::SampleFormat;
use wvt_live::device::{DeviceInfo, StreamConfig};
use wvt_net::format::check_builtin_address;

use crate::cli::bytes;

/// The settings of one SDR (`sdr.N.*`). What is `None` keeps the default of the device.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SdrProfile {
    pub index: u32,
    /// The first line of the profile, for messages.
    line: usize,
    /// "b205", "x310", "bb60" ... ([`SDR_TYPES`])
    pub kind: String,
    pub serial: BString,
    pub args: BString,
    pub fc: Option<f64>,
    pub rate: Option<f64>,
    pub gain_db: Option<f64>,
    pub ref_level_dbm: Option<f64>,
    /// 0 = automatic
    pub bandwidth: Option<f64>,
    pub agc: Option<bool>,
    pub ext_ref: Option<bool>,
    pub bias_tee: Option<bool>,
    pub port: Option<BString>,
    pub reference: Option<&'static str>,
    pub channel: Option<i64>,
    pub ppm: Option<i64>,
    /// BB60: 0 to 3 = 0, 10, 20, 30 dB; -1 = automatic
    pub atten: Option<i64>,
    /// BB60: 0 to 3; -1 = automatic
    pub amp: Option<i64>,
    /// RTL-SDR: 0 off, 1 the I branch, 2 the Q branch
    pub direct_sampling: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GpuMode {
    #[default]
    Auto,
    On,
    Off,
}
impl GpuMode {
    pub fn name(self) -> &'static str {
        ["auto", "on", "off"][self as usize]
    }
    pub fn parse(s: &[u8]) -> Option<GpuMode> {
        match s.to_ascii_lowercase().as_slice() {
            b"auto" => Some(GpuMode::Auto),
            b"on" | b"1" | b"yes" | b"true" => Some(GpuMode::On),
            b"off" | b"0" | b"no" | b"false" => Some(GpuMode::Off),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    // Folders; "~" is the home folder. File names start with the names.
    pub recording_folder: BString,
    pub recording_name: BString,
    pub snapshot_folder: BString,
    pub siggen_folder: BString,
    pub siggen_name: BString,
    pub audio_folder: BString,

    pub recording_container: FileContainer,
    pub recording_cf32: bool,
    pub recording_max_seconds: Option<f64>,
    pub siggen_container: FileContainer,
    pub siggen_sample: SampleFormat,
    pub blue: Blue,
    pub export_band_ci16: bool,

    // The waterfall of a file
    pub fft_size: i64,
    pub fft_window: WindowType,
    pub fft_overlap_pct: f64,
    pub colormap: BString,
    pub db_min: Option<f64>,
    pub db_max: Option<f64>,

    // The live spectrum
    pub live_fft_size: i64,
    pub live_window: WindowType,
    pub live_avg: Option<i64>,
    pub live_rows_per_sec: f64,
    pub live_max_columns: i64,
    pub live_history_rows: i64,
    pub live_density: bool,
    pub live_density_decay: f64,

    pub gpu: GpuMode,
    pub gpu_device: Option<i64>,
    pub ui_scale: f64,
    pub ui_size: (i64, i64),
    pub log_folder: BString,

    // Network streams; empty = the default address, or the built-in format
    pub zmq_address: String,
    pub zmq_ttl: u8,
    pub zmq_format: String,
    pub publish_format: String,

    pub tx_max_gain_db: Option<f64>,
    pub tx_allow: Vec<(f64, f64)>,
    /// Only for `show_text`: the bands of the sources do not overlap.
    pub tx_none: bool,

    /// A type or a profile index; empty = the first device found.
    pub sdr_default: BString,
    /// By index.
    pub sdrs: Vec<SdrProfile>,

    /// Where each key that the file set came from: "wvt.conf:12".
    pub origin: BTreeMap<String, String>,
}
/// Both settings of a BLUE file, also while frames are off.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Blue {
    pub framed: bool,
    pub frame: i32,
}
impl Blue {
    pub fn layout(self) -> BlueLayout {
        if self.framed {
            BlueLayout::Frames(self.frame)
        } else {
            BlueLayout::Stream
        }
    }
}
impl Default for Config {
    fn default() -> Self {
        let folder = || BString::from("~/wvt-recordings/");
        Config {
            recording_folder: folder(),
            recording_name: "wvt".into(),
            snapshot_folder: folder(),
            siggen_folder: folder(),
            siggen_name: "siggen".into(),
            audio_folder: folder(),
            recording_container: FileContainer::SigMf,
            recording_cf32: false,
            recording_max_seconds: None,
            siggen_container: FileContainer::SigMf,
            siggen_sample: SampleFormat::Cf32,
            blue: Blue { framed: false, frame: 1024 },
            export_band_ci16: false,
            fft_size: 1024,
            fft_window: WindowType::BlackmanHarris,
            fft_overlap_pct: 50.0,
            colormap: "viridis".into(),
            db_min: None,
            db_max: None,
            live_fft_size: 2048,
            live_window: WindowType::BlackmanHarris,
            live_avg: None,
            live_rows_per_sec: 30.0,
            live_max_columns: 2048,
            live_history_rows: 600,
            live_density: false,
            live_density_decay: 2.0,
            gpu: GpuMode::Auto,
            gpu_device: None,
            ui_scale: 1.0,
            ui_size: (1600, 950),
            log_folder: BString::default(),
            zmq_address: String::new(),
            zmq_ttl: 1,
            zmq_format: String::new(),
            publish_format: String::new(),
            tx_max_gain_db: None,
            tx_allow: Vec::new(),
            tx_none: false,
            sdr_default: BString::default(),
            sdrs: Vec::new(),
            origin: BTreeMap::new(),
        }
    }
}

/// The types of `sdr.N.type`, and the driver of each.
pub const SDR_TYPES: [(&str, &str); 18] = [
    ("b200", "uhd"),
    ("b205", "uhd"),
    ("b210", "uhd"),
    ("x310", "uhd"),
    ("n310", "uhd"),
    ("x410", "uhd"),
    ("usrp", "uhd"),
    ("bb60", "bb"),
    ("mpcie", "skiq"),
    ("m2", "skiq"),
    ("m2-2280", "skiq"),
    ("z3u", "skiq"),
    ("x2", "skiq"),
    ("x4", "skiq"),
    ("nv100", "skiq"),
    ("sidekiq", "skiq"),
    ("rtlsdr", "rtlsdr"),
    ("sim", "sim"),
];
/// The driver of a type, in any case.
pub fn sdr_driver(kind: &[u8]) -> Option<&'static str> {
    SDR_TYPES.iter().find(|t| kind.eq_ignore_ascii_case(t.0.as_bytes())).map(|t| t.1)
}
fn sdr_types(sep: &str) -> String {
    SDR_TYPES.map(|t| t.0).join(sep)
}

// ---- values ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Kind {
    Folder,
    Name,
    Number(f64, f64),
    Whole(i64, i64),
    /// "a|b|c"
    Choice(&'static str),
    Bool,
    Text,
    /// WxH, each in the range.
    Size(i64, i64),
    Bands,
    Address,
}

enum Value {
    Auto,
    Text(BString),
    Number(f64),
    Whole(i64),
    Choice(usize),
    Flag(bool),
    Size(i64, i64),
    Bands(Vec<(f64, f64)>),
}
/// The table gives each key the accessor of its kind, so the other arms are not used.
impl Value {
    fn text(self) -> BString {
        if let Value::Text(t) = self {
            t
        } else {
            BString::default()
        }
    }
    fn string(self) -> String {
        self.text().to_string()
    }
    fn number(self) -> Option<f64> {
        if let Value::Number(v) = self {
            Some(v)
        } else {
            None
        }
    }
    fn whole(self) -> Option<i64> {
        if let Value::Whole(v) = self {
            Some(v)
        } else {
            None
        }
    }
    fn choice(self) -> Option<usize> {
        if let Value::Choice(v) = self {
            Some(v)
        } else {
            None
        }
    }
    fn flag(self) -> bool {
        matches!(self, Value::Flag(true))
    }
}

fn trim(mut s: &[u8]) -> &[u8] {
    while let [first, rest @ ..] = s {
        if !is_space(*first) {
            break;
        }
        s = rest;
    }
    while let [rest @ .., last] = s {
        if !is_space(*last) {
            break;
        }
        s = rest;
    }
    s
}

/// As `strtoll` with base 10, for the whole text.
pub fn parse_whole(s: &[u8]) -> Option<i64> {
    let start = s.iter().position(|c| !is_space(*c))?;
    s[start..].to_str().ok()?.parse().ok()
}

/// A number in base units, plain or in scientific notation. No SI suffixes: for "61.44M"
/// the error is "use 61.44e6", for others it can be empty.
fn parse_number(s: &[u8]) -> Result<f64, String> {
    let t = trim(s);
    let Some((v, end)) = strtod(t) else { return Err(String::new()) };
    let digits = t[..end].iter().take_while(|c| !matches!(c, b'e' | b'E')).any(|c| matches!(c, b'1'..=b'9'));
    let underflow = v.abs() < f64::MIN_POSITIVE && digits;
    // Decimal only: no hex floats, "inf" or "nan".
    if end == t.len() && v.is_finite() && !underflow && !t.iter().any(|c| b"xXiInN".contains(c)) {
        return Ok(v);
    }
    let mut rest = trim(&t[end..]);
    let mut exp = String::new();
    let scale = match rest.first() {
        Some(b'k') => 3,
        Some(b'M') => 6,
        Some(b'G') => 9,
        Some(b'T') => 12,
        Some(b'm') => -3,
        Some(b'u') => -6,
        Some(b'n') => -9,
        _ => 0,
    };
    if scale != 0 {
        exp = format!("e{scale}");
        rest = &rest[1..];
    }
    let unit = ["", "hz", "s/s", "sps", "dbm", "db", "s"].iter().any(|u| rest.eq_ignore_ascii_case(u.as_bytes()));
    Err(if unit { format!("use {}{exp} (base units, no suffix)", BStr::new(trim(&t[..end]))) } else { String::new() })
}

fn g(v: f64) -> String {
    fmt_g(v, 6)
}

fn parse_value(kind: Kind, auto: bool, text: &BStr) -> Result<Value, String> {
    let low = BString::from(text.to_ascii_lowercase());
    if auto && low == "auto" {
        return Ok(Value::Auto);
    }
    let or_auto = if auto { " or auto" } else { "" };
    let with_hint = |h: String| if h.is_empty() { h } else { format!("; {h}") };
    match kind {
        Kind::Folder if text.is_empty() => Err("wants a folder".into()),
        Kind::Folder if !os::is_absolute(&expand_home(text)) => {
            let hint =
                if cfg!(windows) { r"start it with a drive (C:\), \\server, / or ~/" } else { "start it with / or ~/" };
            Err(format!("'{text}' is not an absolute folder ({hint})"))
        }
        Kind::Name if text.is_empty() || os::last_sep(text).is_some() => {
            Err(format!("wants a file name start without '/' (got '{text}')"))
        }
        Kind::Folder | Kind::Name | Kind::Text => Ok(Value::Text(text.into())),
        Kind::Number(lo, hi) => {
            let v = parse_number(text).map_err(|h| format!("'{text}' is not a number{or_auto}{}", with_hint(h)))?;
            if v < lo || v > hi {
                return Err(format!("wants {} to {}{or_auto} (got {text})", g(lo), g(hi)));
            }
            Ok(Value::Number(v))
        }
        Kind::Whole(lo, hi) => parse_whole(text).filter(|v| (lo..=hi).contains(v)).map(Value::Whole).ok_or_else(|| {
            format!("wants a whole number from {} to {}{or_auto} (got '{text}')", g(lo as f64), g(hi as f64))
        }),
        Kind::Choice(all) => all.split('|').position(|c| low == c).map(Value::Choice).ok_or_else(|| {
            format!("wants {}{} (got '{text}')", all.replace('|', ", "), if auto { ", auto" } else { "" })
        }),
        Kind::Bool => match low.as_slice() {
            b"on" | b"yes" | b"true" | b"1" => Ok(Value::Flag(true)),
            b"off" | b"no" | b"false" | b"0" => Ok(Value::Flag(false)),
            _ => Err(format!("wants on or off (got '{text}')")),
        },
        Kind::Address => {
            let checked = check_builtin_address(&text.to_str_lossy());
            checked.map(|()| Value::Text(text.into())).map_err(|e| format!("wants a stream address: {e}"))
        }
        Kind::Size(lo, hi) => {
            let side = |s: &[u8]| parse_whole(s).filter(|v| (lo..=hi).contains(v));
            let size = low.split_once_str("x").and_then(|(w, h)| Some((side(w)?, side(h)?)));
            size.map(|(w, h)| Value::Size(w, h))
                .ok_or_else(|| format!("wants WxH, each from {} to {} (got '{text}')", g(lo as f64), g(hi as f64)))
        }
        Kind::Bands => {
            let band = |part: &[u8]| {
                let ends: Vec<_> = part.split_str(":").map(|s| parse_number(trim(s))).collect();
                match ends.as_slice() {
                    [Ok(lo), Ok(hi)] if *lo >= 0.0 && hi > lo => return Ok((*lo, *hi)),
                    // The hint of the first end that is not a number.
                    [Err(h), _] | [Ok(_), Err(h)] => Err(h.clone()),
                    _ => Err(String::new()),
                }
                .map_err(|h| {
                    format!(
                        "wants bands LO:HI in Hz, separated by commas, e.g. 902e6:928e6 (got '{}'){}",
                        BStr::new(trim(part)),
                        with_hint(h)
                    )
                })
            };
            text.split_str(",").map(|p| band(trim(p))).collect::<Result<_, String>>().map(Value::Bands)
        }
    }
}

// ---- the key table --------------------------------------------------------------------

/// A number as the file writes it: base units, from 1e4 up with an exponent that is a
/// multiple of 3 ("61.44e6", "1024", "-20").
fn num(v: f64) -> BString {
    if v.abs() < 1e4 || !v.is_finite() {
        return fmt_g(v, 12).into();
    }
    let e = (v.abs().log10() / 3.0).floor() as i32 * 3;
    format!("{}e{e}", fmt_g(v / 10f64.powf(e.into()), 12)).into()
}
fn opt_num(v: Option<f64>) -> BString {
    v.map_or(BString::default(), num)
}
fn whole(v: i64) -> BString {
    v.to_string().into()
}
fn on_off(b: bool) -> BString {
    if b { "on" } else { "off" }.into()
}
const UNSET: BString = BString::new(Vec::new());

const WINDOWS: &str = "rect|hann|hamming|blackman|blackman-harris|flat-top";
const WINDOWS_HELP: &str = "rect | hann | hamming | blackman | blackman-harris | flat-top";
const CONTAINERS: &str = "sigmf | raw | blue";
const SAMPLES: [SampleFormat; 4] = [SampleFormat::Cf32, SampleFormat::Ci16, SampleFormat::Ci8, SampleFormat::Cu8];
fn window_name(w: WindowType) -> BString {
    WINDOWS.split('|').nth(w as usize).unwrap_or_default().into()
}
fn pick<T: Copy>(all: &[T], v: Value) -> T {
    all[v.choice().unwrap_or(0)]
}

struct Key {
    name: &'static str,
    kind: Kind,
    auto: bool,
    /// The comment after the value in --write-config.
    help: &'static str,
    set: fn(&mut Config, Value),
    /// The value as text; empty = not set. Then --write-config writes "# name = example"
    /// and --show-config writes `meaning`.
    get: fn(&Config) -> BString,
    example: &'static str,
    meaning: &'static str,
    /// A heading before this key in --write-config.
    section: &'static str,
}
fn key(
    name: &'static str,
    kind: Kind,
    help: &'static str,
    set: fn(&mut Config, Value),
    get: fn(&Config) -> BString,
) -> Key {
    Key { name, kind, auto: false, help, set, get, example: "", meaning: "not set", section: "" }
}
impl Key {
    fn auto(self) -> Key {
        Key { auto: true, ..self }
    }
    fn unset(self, example: &'static str, meaning: &'static str) -> Key {
        Key { example, meaning, ..self }
    }
    fn section(self, section: &'static str) -> Key {
        Key { section, ..self }
    }
}

static KEYS: LazyLock<Vec<Key>> = LazyLock::new(|| {
    use Kind::*;
    vec![
        key("recording.folder", Folder, "", |c, v| c.recording_folder = v.text(), |c| c.recording_folder.clone())
            .section("folders"),
        key(
            "recording.name",
            Name,
            "file names: <name>_<date>_<time>_<fc>_<rate>",
            |c, v| c.recording_name = v.text(),
            |c| c.recording_name.clone(),
        ),
        key("snapshot.folder", Folder, "", |c, v| c.snapshot_folder = v.text(), |c| c.snapshot_folder.clone()),
        key("siggen.folder", Folder, "", |c, v| c.siggen_folder = v.text(), |c| c.siggen_folder.clone()),
        key("siggen.name", Name, "", |c, v| c.siggen_name = v.text(), |c| c.siggen_name.clone()),
        key("audio.folder", Folder, "", |c, v| c.audio_folder = v.text(), |c| c.audio_folder.clone()),
        key(
            "recording.format",
            Choice(FileContainer::CHOICES),
            CONTAINERS,
            |c, v| c.recording_container = pick(&FileContainer::ALL, v),
            |c| c.recording_container.name().into(),
        )
        .section("file formats"),
        key(
            "recording.sample",
            Choice("native|cf32"),
            "native (cu8 RTL-SDR, ci16 USRP/BB60/Sidekiq) | cf32",
            |c, v| c.recording_cf32 = v.choice() == Some(1),
            |c| if c.recording_cf32 { "cf32" } else { "native" }.into(),
        ),
        key(
            "recording.max_seconds",
            Number(0.0, 1e300),
            "0 = no limit",
            |c, v| c.recording_max_seconds = v.number().filter(|v| *v > 0.0),
            |c| num(c.recording_max_seconds.unwrap_or(0.0)),
        ),
        key(
            "siggen.format",
            Choice(FileContainer::CHOICES),
            CONTAINERS,
            |c, v| c.siggen_container = pick(&FileContainer::ALL, v),
            |c| c.siggen_container.name().into(),
        ),
        key(
            "siggen.sample",
            Choice("cf32|ci16|ci8|cu8"),
            "cf32 | ci16 | ci8 | cu8",
            |c, v| c.siggen_sample = pick(&SAMPLES, v),
            |c| c.siggen_sample.short().into(),
        ),
        key(
            "blue.type",
            Choice("1000|2000"),
            "BLUE files: 1000 (one stream) | 2000 (frames of blue.frame_size)",
            |c, v| c.blue.framed = v.choice() == Some(1),
            |c| if c.blue.framed { "2000" } else { "1000" }.into(),
        ),
        key(
            "blue.frame_size",
            Whole(1, BlueLayout::MAX_FRAME as i64),
            "samples per frame of a type 2000 BLUE file",
            |c, v| c.blue.frame = v.whole().unwrap_or(1) as i32,
            |c| whole(c.blue.frame.into()),
        ),
        key(
            "export.band_sample",
            Choice("cf32|ci16"),
            "region export with a band filter: cf32 | ci16",
            |c, v| c.export_band_ci16 = v.choice() == Some(1),
            |c| if c.export_band_ci16 { "ci16" } else { "cf32" }.into(),
        ),
        key(
            "fft.size",
            Whole(64, 65536),
            "power of two, 64 to 65536",
            |c, v| c.fft_size = v.whole().unwrap_or(0),
            |c| whole(c.fft_size),
        )
        .section("file waterfall FFT"),
        key(
            "fft.window",
            Choice(WINDOWS),
            WINDOWS_HELP,
            |c, v| c.fft_window = pick(&WindowType::ALL, v),
            |c| window_name(c.fft_window),
        ),
        key(
            "fft.overlap_pct",
            Number(0.0, 95.0),
            "0 to 95",
            |c, v| c.fft_overlap_pct = v.number().unwrap_or(0.0),
            |c| num(c.fft_overlap_pct),
        ),
        key(
            "display.colormap",
            Text,
            "an ImPlot colormap: viridis | plasma | hot | cool | jet | twilight | greys ...",
            |c, v| c.colormap = v.text().to_ascii_lowercase().into(),
            |c| c.colormap.clone(),
        ),
        key("display.db_min", Number(-400.0, 400.0), "", |c, v| c.db_min = v.number(), |c| opt_num(c.db_min))
            .auto()
            .unset("auto", "auto"),
        key("display.db_max", Number(-400.0, 400.0), "", |c, v| c.db_max = v.number(), |c| opt_num(c.db_max))
            .auto()
            .unset("auto", "auto"),
        key(
            "live.fft_size",
            Whole(64, 65536),
            "power of two, 64 to 65536",
            |c, v| c.live_fft_size = v.whole().unwrap_or(0),
            |c| whole(c.live_fft_size),
        )
        .section("live spectrum"),
        key(
            "live.window",
            Choice(WINDOWS),
            "",
            |c, v| c.live_window = pick(&WindowType::ALL, v),
            |c| window_name(c.live_window),
        ),
        key(
            "live.avg",
            Whole(1, 64),
            "auto (all new samples) | 1 to 64",
            |c, v| c.live_avg = v.whole(),
            |c| c.live_avg.map_or("auto".into(), whole),
        )
        .auto(),
        key(
            "live.rows_per_sec",
            Number(1.0, 100.0),
            "1 to 100",
            |c, v| c.live_rows_per_sec = v.number().unwrap_or(1.0),
            |c| num(c.live_rows_per_sec),
        ),
        key(
            "live.max_columns",
            Whole(64, 8192),
            "64 to 8192; more bins are max-pooled",
            |c, v| c.live_max_columns = v.whole().unwrap_or(0),
            |c| whole(c.live_max_columns),
        ),
        key(
            "live.history_rows",
            Whole(64, 4096),
            "64 to 4096",
            |c, v| c.live_history_rows = v.whole().unwrap_or(0),
            |c| whole(c.live_history_rows),
        ),
        key("live.density", Bool, "on | off", |c, v| c.live_density = v.flag(), |c| on_off(c.live_density)),
        key(
            "live.density_decay",
            Number(0.0, 3600.0),
            "s; 0 = no decay",
            |c, v| c.live_density_decay = v.number().unwrap_or(0.0),
            |c| num(c.live_density_decay),
        ),
        key(
            "gpu",
            Choice("auto|on|off"),
            "auto | on | off   (env WVT_GPU)",
            |c, v| c.gpu = pick(&[GpuMode::Auto, GpuMode::On, GpuMode::Off], v),
            |c| c.gpu.name().into(),
        )
        .section("general"),
        key("gpu.device", Whole(0, 63), "", |c, v| c.gpu_device = v.whole(), |c| c.gpu_device.map_or(UNSET, whole))
            .unset("0", "the best GPU"),
        key(
            "ui.scale",
            Number(0.5, 4.0),
            "0.5 to 4         (env WVT_SCALE)",
            |c, v| c.ui_scale = v.number().unwrap_or(1.0),
            |c| num(c.ui_scale),
        ),
        key(
            "ui.geometry",
            Size(100, 16384),
            "window size WxH",
            |c, v| {
                if let Value::Size(w, h) = v {
                    c.ui_size = (w, h);
                }
            },
            |c| format!("{}x{}", c.ui_size.0, c.ui_size.1).into(),
        ),
        key("log.folder", Folder, "(env WVT_LOG_DIR)", |c, v| c.log_folder = v.text(), |c| c.log_folder.clone()).unset(
            "~/wvt/logs/",
            if cfg!(windows) { "$WVT_LOG_DIR, then %TEMP%" } else { "$WVT_LOG_DIR, then $TMPDIR, then /tmp" },
        ),
        key(
            "zmq.address",
            Address,
            "host[:port] of the publisher (TCP), or udp://a.b.c.d[:port] | [iface;]group[:port]",
            |c, v| c.zmq_address = v.string(),
            |c| c.zmq_address.as_str().into(),
        )
        .unset(
            "192.168.1.20:5600",
            "this computer's address, port 5600 (else 127.0.0.1:5600); the publisher listens on *:5600",
        )
        .section("network stream (--publish, Publish, the ZMQ stream device)"),
        key(
            "zmq.ttl",
            Whole(1, 255),
            "multicast hops: 1 = the local network",
            |c, v| c.zmq_ttl = v.whole().unwrap_or(1) as u8,
            |c| whole(c.zmq_ttl.into()),
        ),
        key(
            "zmq.format",
            Text,
            "the ZMQ stream device's message format: wvt | NAME of <config folder>/zmq_NAME.ini",
            |c, v| c.zmq_format = v.string(),
            |c| c.zmq_format.as_str().into(),
        )
        .unset("gnuradio_sub_cf32", "wvt, the built-in format"),
        key(
            "publish.format",
            Text,
            "the publisher's message format: wvt | NAME of <config folder>/zmq_NAME.ini",
            |c, v| c.publish_format = v.string(),
            |c| c.publish_format.as_str().into(),
        )
        .unset("gnuradio_sub_cf32", "wvt, the built-in format"),
        key(
            "tx.max_gain_db",
            Number(-100.0, 200.0),
            "",
            |c, v| c.tx_max_gain_db = v.number(),
            |c| opt_num(c.tx_max_gain_db),
        )
        .unset("60", "no limit")
        .section("transmit limits (only stricter than the environment and the options)"),
        key(
            "tx.allow",
            Bands,
            "",
            |c, v| {
                if let Value::Bands(b) = v {
                    c.tx_allow = b;
                }
            },
            |c| {
                if c.tx_none {
                    return "(no frequency: the allowed bands do not overlap)".into();
                }
                let all: Vec<String> = c.tx_allow.iter().map(|(lo, hi)| format!("{}:{}", num(*lo), num(*hi))).collect();
                all.join(", ").into()
            },
        )
        .unset("902e6:928e6, 2.4e9:2.5e9", "any frequency"),
        key(
            "sdr.default",
            Text,
            "",
            |c, v| c.sdr_default = v.text().to_ascii_lowercase().into(),
            |c| c.sdr_default.clone(),
        )
        .unset("b205", "the first device found")
        .section("SDRs"),
    ]
});

/// `sdr.N.<field>`
struct ProfileKey {
    field: &'static str,
    kind: Kind,
    auto: bool,
    /// The drivers that the field is for; empty = all.
    drivers: &'static [&'static str],
    set: fn(&mut SdrProfile, Value),
    /// Empty = not set.
    get: fn(&SdrProfile) -> BString,
}
impl ProfileKey {
    fn is_for(&self, driver: &str) -> bool {
        self.drivers.is_empty() || self.drivers.contains(&driver)
    }
}

static PROFILE_KEYS: LazyLock<Vec<ProfileKey>> = LazyLock::new(|| {
    use Kind::*;
    const REFS: [&str; 3] = ["internal", "external", "gpsdo"];
    const GAIN: &[&str] = &["uhd", "skiq", "rtlsdr", "sim"];
    fn field(
        field: &'static str,
        kind: Kind,
        drivers: &'static [&'static str],
        set: fn(&mut SdrProfile, Value),
        get: fn(&SdrProfile) -> BString,
    ) -> ProfileKey {
        ProfileKey { field, kind, auto: false, drivers, set, get }
    }
    let auto = |k: ProfileKey| ProfileKey { auto: true, ..k };
    vec![
        field(
            "type",
            Text,
            &[],
            |p, v| p.kind = v.text().to_ascii_lowercase().to_str_lossy().into(),
            |p| p.kind.as_str().into(),
        ),
        field("serial", Text, &[], |p, v| p.serial = v.text(), |p| p.serial.clone()),
        field("args", Text, &[], |p, v| p.args = v.text(), |p| p.args.clone()),
        field("fc", Number(0.0, 1e12), &[], |p, v| p.fc = v.number(), |p| opt_num(p.fc)),
        field("rate", Number(1.0, 1e10), &[], |p, v| p.rate = v.number(), |p| opt_num(p.rate)),
        field("gain_db", Number(-100.0, 200.0), GAIN, |p, v| p.gain_db = v.number(), |p| opt_num(p.gain_db)),
        field(
            "ref_level_dbm",
            Number(-130.0, 20.0),
            &["bb"],
            |p, v| p.ref_level_dbm = v.number(),
            |p| opt_num(p.ref_level_dbm),
        ),
        field("agc", Bool, GAIN, |p, v| p.agc = Some(v.flag()), |p| p.agc.map_or(UNSET, on_off)),
        field("port", Text, &["uhd", "skiq"], |p, v| p.port = Some(v.text()), |p| p.port.clone().unwrap_or_default()),
        auto(field(
            "bandwidth",
            Number(1.0, 1e10),
            &["uhd", "bb", "skiq"],
            |p, v| p.bandwidth = Some(v.number().unwrap_or(0.0)),
            |p| p.bandwidth.map_or(UNSET, |b| if b > 0.0 { num(b) } else { "auto".into() }),
        )),
        field(
            "ref",
            Choice("internal|external|gpsdo"),
            &["uhd"],
            |p, v| p.reference = Some(pick(&REFS, v)),
            |p| p.reference.unwrap_or_default().into(),
        ),
        field("channel", Whole(0, 63), &["uhd"], |p, v| p.channel = v.whole(), |p| p.channel.map_or(UNSET, whole)),
        auto(field(
            "atten",
            Choice("0|10|20|30"),
            &["bb"],
            |p, v| p.atten = Some(v.choice().map_or(-1, |c| c as i64)),
            |p| p.atten.map_or(UNSET, |a| if a < 0 { "auto".into() } else { whole(a * 10) }),
        )),
        auto(field(
            "amp",
            Whole(0, 3),
            &["bb"],
            |p, v| p.amp = Some(v.whole().unwrap_or(-1)),
            |p| p.amp.map_or(UNSET, |a| if a < 0 { "auto".into() } else { whole(a) }),
        )),
        field("ext_ref", Bool, &["bb", "skiq"], |p, v| p.ext_ref = Some(v.flag()), |p| p.ext_ref.map_or(UNSET, on_off)),
        field(
            "direct_sampling",
            Choice("off|i|q"),
            &["rtlsdr"],
            |p, v| p.direct_sampling = v.choice(),
            |p| p.direct_sampling.map_or(UNSET, |d| ["off", "i", "q"][d].into()),
        ),
        field("bias_tee", Bool, &["rtlsdr"], |p, v| p.bias_tee = Some(v.flag()), |p| p.bias_tee.map_or(UNSET, on_off)),
        field("ppm", Whole(-1000, 1000), &["rtlsdr"], |p, v| p.ppm = v.whole(), |p| p.ppm.map_or(UNSET, whole)),
    ]
});

// ---- the text -------------------------------------------------------------------------

/// One line as key (lower case) and value; `None` when it is empty or a comment.
fn split_line(line: &[u8]) -> Result<Option<(BString, BString)>, &'static str> {
    const WANT: &str = "expected key = value";
    // "#" starts a comment at the line start or after a space or tab, outside quotes.
    let comment = |i: usize| line[i] == b'#' && (i == 0 || matches!(line[i - 1], b' ' | b'\t'));
    let Some(eq) = (0..line.len()).find(|&i| line[i] == b'=' || comment(i)) else {
        return if trim(line).is_empty() { Ok(None) } else { Err(WANT) };
    };
    let key = trim(&line[..eq]);
    if line[eq] == b'#' {
        return if key.is_empty() { Ok(None) } else { Err(WANT) };
    }
    if key.is_empty() {
        return Err("a value without a key");
    }
    let key = BString::from(key.to_ascii_lowercase());
    let blanks = line[eq + 1..].iter().take_while(|c| matches!(c, b' ' | b'\t')).count();
    let start = eq + 1 + blanks;
    if line.get(start) != Some(&b'"') {
        let end = (start..line.len()).find(|&i| comment(i)).unwrap_or(line.len());
        return Ok(Some((key, trim(&line[start..end]).into())));
    }
    // Quoted: \" and \\ are escapes; after the closing quote only a comment.
    let mut value = BString::default();
    let mut rest = &line[start + 1..];
    loop {
        match rest {
            [] => return Err("the quote is not closed"),
            [b'"', after @ ..] => {
                let after = trim(after);
                if !after.is_empty() && after[0] != b'#' {
                    return Err("text after the closing quote");
                }
                return Ok(Some((key, value)));
            }
            [b'\\', c @ (b'"' | b'\\'), r @ ..] | [c, r @ ..] => {
                value.push(*c);
                rest = r;
            }
        }
    }
}

/// "sdr.12.rate" -> 12, "rate"
fn profile_key(key: &[u8]) -> Option<(u32, &[u8])> {
    let (index, field) = key.strip_prefix(b"sdr.")?.split_once_str(".")?;
    if !(1..=2).contains(&index.len()) || !index.iter().all(u8::is_ascii_digit) {
        return None;
    }
    Some((index.to_str().ok()?.parse().ok()?, field))
}

/// Edit distance, for "did you mean".
fn distance(a: &[u8], b: &[u8]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut diag = std::mem::replace(&mut row[0], i + 1);
        for (j, cb) in b.iter().enumerate() {
            let up = row[j + 1];
            row[j + 1] = (up + 1).min(row[j] + 1).min(diag + usize::from(ca != cb));
            diag = up;
        }
    }
    row[b.len()]
}
fn unknown_key(key: &BStr, names: impl Iterator<Item = String>) -> String {
    let mut best = (2.max(key.len() / 4) + 1, String::new());
    for n in names {
        let d = distance(key, n.as_bytes());
        if d < best.0 {
            best = (d, n);
        }
    }
    let near = if best.1.is_empty() { String::new() } else { format!(" (did you mean '{}'?)", best.1) };
    format!("unknown key '{key}'{near}")
}
fn profile_names(index: u32) -> impl Iterator<Item = String> {
    PROFILE_KEYS.iter().map(move |k| format!("sdr.{index}.{}", k.field))
}

impl Config {
    fn profile(&mut self, index: u32, line: usize) -> &mut SdrProfile {
        let at = self.sdrs.binary_search_by_key(&index, |p| p.index).unwrap_or_else(|at| {
            self.sdrs.insert(at, SdrProfile { index, line, ..Default::default() });
            at
        });
        &mut self.sdrs[at]
    }

    /// `name` goes in the messages ("wvt.conf:12: ..."). The rest of the text still applies
    /// when a line has a problem.
    pub fn parse(text: &[u8], name: &str) -> (Config, Vec<String>) {
        let mut cfg = Config::default();
        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        let mut warnings: Vec<(usize, String)> = Vec::new();
        let mut lines: Vec<&[u8]> = text.split(|c| *c == b'\n').collect();
        if lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        for (n, line) in (1..).zip(lines) {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let set = match split_line(line) {
                Ok(None) => continue,
                Ok(Some((key, value))) => cfg.set(key.as_ref(), value.as_ref(), n).map(|()| key),
                Err(e) => Err(format!("{e}: '{}'", BStr::new(trim(line)))),
            };
            match set {
                Ok(key) => {
                    let key = key.to_string(); // the name of a key in the table
                    if let Some(old) = seen.insert(key.clone(), n) {
                        warnings.push((n, format!("{key} is set again; this line replaces line {old}")));
                    }
                    cfg.origin.insert(key, format!("{name}:{n}"));
                }
                Err(e) => warnings.push((n, e)),
            }
        }
        cfg.check(&seen, &mut warnings);
        warnings.sort_by_key(|w| w.0); // stable
        (cfg, warnings.into_iter().map(|(n, w)| format!("{name}:{n}: {w}")).collect())
    }

    /// Sets one key, or says why not.
    fn set(&mut self, key: &BStr, value: &BStr, line: usize) -> Result<(), String> {
        let parse =
            |kind, auto| parse_value(kind, auto, value).map_err(|e| format!("{key}: {e}; the line is not used"));
        if let Some((index, field)) = profile_key(key) {
            let k = PROFILE_KEYS.iter().find(|k| field == k.field.as_bytes());
            let k = k.ok_or_else(|| unknown_key(key, profile_names(index)))?;
            let v = parse(k.kind, k.auto)?;
            if k.field == "type" && sdr_driver(value).is_none() {
                return Err(format!(
                    "{key}: unknown type '{value}' (types: {}); the line is not used",
                    sdr_types(", ")
                ));
            }
            (k.set)(self.profile(index, line), v);
            return Ok(());
        }
        let k = KEYS.iter().find(|k| *key == k.name).ok_or_else(|| {
            let sdr = key.starts_with(b"sdr.").then(|| profile_names(0)).into_iter().flatten();
            unknown_key(key, KEYS.iter().map(|k| k.name.to_string()).chain(sdr))
        })?;
        let v = parse(k.kind, k.auto)?;
        if let (Value::Whole(n), "fft.size" | "live.fft_size") = (&v, k.name) {
            if n.count_ones() != 1 {
                return Err(format!("{key}: wants a power of two (got {value}); the line is not used"));
            }
        }
        (k.set)(self, v);
        Ok(())
    }

    /// The checks across lines.
    fn check(&mut self, seen: &BTreeMap<String, usize>, warnings: &mut Vec<(usize, String)>) {
        for p in &self.sdrs {
            let i = p.index;
            let Some(driver) = sdr_driver(p.kind.as_bytes()) else {
                warnings.push((p.line, format!("sdr.{i} has no sdr.{i}.type; the profile is not used")));
                continue;
            };
            for k in PROFILE_KEYS.iter().filter(|k| !k.is_for(driver)) {
                let name = format!("sdr.{i}.{}", k.field);
                if let Some(n) = seen.get(&name) {
                    warnings.push((*n, format!("{name} does not apply to a {}; it is not used", p.kind)));
                }
            }
        }
        let line = |key: &str| seen.get(key).copied().unwrap_or(0);
        if let (Some(lo), Some(hi)) = (self.db_min, self.db_max) {
            if lo >= hi {
                let (lo, hi) = (g(lo), g(hi));
                let w =
                    format!("display.db_min ({lo}) is not below display.db_max ({hi}); the automatic range is used");
                warnings.push((line("display.db_max"), w));
                (self.db_min, self.db_max) = (None, None);
            }
        }
        let d = &self.sdr_default;
        if d.is_empty() {
            return;
        }
        if d.iter().all(u8::is_ascii_digit) {
            if self.default_profile().is_none() {
                warnings.push((line("sdr.default"), format!("sdr.default: there is no profile sdr.{d}.*")));
            }
        } else if sdr_driver(d).is_none() {
            let w = format!("sdr.default: '{d}' is not a profile index or an SDR type");
            warnings.push((line("sdr.default"), w));
        }
    }

    /// The profile that `sdr.default` names by its index.
    pub fn default_profile(&self) -> Option<&SdrProfile> {
        let i = parse_whole(&self.sdr_default).filter(|_| self.sdr_default.iter().all(u8::is_ascii_digit))?;
        self.sdrs.iter().find(|p| i64::from(p.index) == i)
    }

    pub fn load(path: &BStr) -> Result<(Config, Vec<String>), String> {
        let text =
            std::fs::read(os::to_path(path)).map_err(|_| format!("cannot read the configuration file {path}"))?;
        Ok(Config::parse(&text, &BStr::new(os::base_name(path)).to_string()))
    }

    // ---- devices ----

    /// The first profile whose type fits the device and whose serial and args, where set,
    /// match it.
    pub fn profile_for(&self, d: &DeviceInfo) -> Option<&SdrProfile> {
        self.sdrs.iter().find(|p| {
            let serial = [b"serial=", p.serial.as_slice()].concat();
            type_fits(p.kind.as_bytes(), d)
                && (p.serial.is_empty()
                    || p.serial.eq_ignore_ascii_case(d.serial.as_bytes())
                    || args_contain(&d.args, &serial)
                    || p.serial.eq_ignore_ascii_case(d.args.as_bytes()))
                && args_contain(&d.args, &p.args)
        })
    }
    /// The ZMQ stream of a device list receives on zmq.address, when it is set.
    pub fn apply_zmq_address(&self, devices: &mut [DeviceInfo]) {
        if self.zmq_address.is_empty() {
            return;
        }
        for d in devices.iter_mut().filter(|d| d.driver == "zmq") {
            d.args.clone_from(&self.zmq_address);
            d.label = format!("ZMQ stream ({})", self.zmq_address);
        }
    }
    /// The device that `sdr.default` asks for.
    pub fn default_device<'a>(&self, devices: &'a [DeviceInfo]) -> Option<&'a DeviceInfo> {
        let want = &self.sdr_default;
        if want.iter().all(u8::is_ascii_digit) {
            let p = self.default_profile().filter(|p| !p.kind.is_empty())?;
            return devices.iter().find(|d| self.profile_for(d).is_some_and(|q| q.index == p.index));
        }
        devices.iter().find(|d| type_fits(want, d))
    }

    // ---- the text of a file ----

    /// Every key with its value and a comment; a key that is not set is a comment line with
    /// an example. Parsing the text gives this configuration again.
    pub fn file_text(&self) -> BString {
        let mut out = BString::from(
            "# wvt configuration file (issue #88)\n\
             # One \"key = value\" per line. \"#\" starts a comment (at the line start or after a space).\n\
             # Numbers are in base units (Hz, S/s, s, dB), in scientific notation: 61.44e6 = 61.44 MS/s.\n\
             # \"~\" is the home folder.\n\
             # Order: built-in default < this file < environment variable < command-line option.\n",
        );
        for k in KEYS.iter() {
            if !k.section.is_empty() {
                out.push_str(format!("\n{:-<79}\n", format!("# ---- {} ", k.section)));
            }
            if k.name == "sdr.default" {
                out.push_str(
                    "# sdr.default: a type (the first profile and the first device of that type)\n\
                     # or a profile index. Not set: the first device that the scan finds.\n",
                );
            }
            let v = (k.get)(self);
            if v.is_empty() {
                file_line(&mut out, k.name, BStr::new(k.example), k.help, true);
            } else {
                file_line(&mut out, k.name, quoted(&v).as_ref(), k.help, false);
            }
        }
        out.push_str(format!(
            "\n# Profiles: sdr.N.<field>, N from 0 to 99. A device uses the first profile whose type\n\
             # fits it and whose serial and args, where set, match it.\n# Types: {}.\n",
            sdr_types(" ")
        ));
        for p in &self.sdrs {
            out.push_str(format!("\n# Profile {}\n", p.index));
            for (name, v) in p.values() {
                file_line(&mut out, &name, quoted(&v).as_ref(), "", false);
            }
        }
        if self.sdrs.is_empty() {
            out.push_str("\n# Profile 0, an example:\n");
            for (field, value, comment) in [
                ("type", "b205", ""),
                ("serial", "31DDAD7", "only this unit"),
                ("fc", "100e6", ""),
                ("rate", "61.44e6", ""),
                ("gain_db", "0", "BB60: sdr.0.ref_level_dbm"),
                ("agc", "off", ""),
                ("port", "TX/RX", "USRP antenna or Sidekiq RF port"),
                ("bandwidth", "auto", ""),
                ("ref", "internal", "USRP: internal | external | gpsdo"),
                ("channel", "0", "USRP"),
            ] {
                file_line(&mut out, &format!("sdr.0.{field}"), BStr::new(value), comment, true);
            }
            out.push_str(
                "# Also: atten, amp (BB60), ext_ref (BB60, Sidekiq), direct_sampling, bias_tee, ppm (RTL-SDR).\n",
            );
        }
        out
    }

    /// One line per key (--show-config): the name, the value in effect, and where it came
    /// from: `sources`, else the line in the file, else "default".
    pub fn show_text(&self, sources: &BTreeMap<&str, String>) -> BString {
        let mut out = BString::default();
        let mut line = |key: &str, value: &BStr| {
            let from = sources.get(key).or_else(|| self.origin.get(key)).map_or("default", String::as_str);
            let mut s = BString::from(format!("{key:<22}= "));
            s.push_str(value);
            pad(&mut s, 2, 56);
            s.push_str(from);
            out.push_str(s);
            out.push_byte(b'\n');
        };
        for k in KEYS.iter() {
            let v = (k.get)(self);
            if v.is_empty() {
                line(k.name, BStr::new(&format!("({})", k.meaning)));
            } else {
                line(k.name, v.as_ref());
            }
        }
        for (name, v) in self.sdrs.iter().flat_map(SdrProfile::values) {
            line(&name, v.as_ref());
        }
        out
    }
}

impl SdrProfile {
    /// The fields that are set, with their names.
    fn values(&self) -> impl Iterator<Item = (String, BString)> + '_ {
        let all = PROFILE_KEYS.iter().map(|k| (format!("sdr.{}.{}", self.index, k.field), (k.get)(self)));
        all.filter(|(_, v)| !v.is_empty())
    }
    /// Copies the fields that are set, except those in `keep` (set by options).
    pub fn apply(&self, c: &mut StreamConfig, keep: &[&str]) {
        let kept = |field: &&str| keep.contains(field);
        let used = |field: &str| PROFILE_KEYS.iter().any(|k| k.field == field && k.is_for(&c.driver));
        let gain = used("gain_db") && !kept(&"gain");
        let agc = used("agc") && !kept(&"gain") && !kept(&"agc");
        if let Some(v) = self.fc.filter(|_| !kept(&"fc")) {
            c.fc = v;
        }
        if let Some(v) = self.rate.filter(|_| !kept(&"rate")) {
            c.rate = v;
        }
        if let Some(v) = self.gain_db.filter(|_| gain) {
            c.gain = v;
        }
        if let Some(v) = self.ref_level_dbm.filter(|_| used("ref_level_dbm") && !kept(&"gain")) {
            c.gain = v;
        }
        if let Some(v) = self.agc.filter(|_| agc) {
            c.agc = v;
        }
        let set = |field: &str| used(field) && !kept(&field);
        if let Some(v) = self.port.as_ref().filter(|_| set("port")) {
            c.antenna.clone_from(v);
        }
        if let Some(v) = self.bandwidth.filter(|_| set("bandwidth")) {
            c.bandwidth = v;
        }
        if let Some(v) = self.reference.filter(|_| set("ref")) {
            c.reference = v.into();
        }
        if let Some(v) = self.channel.filter(|_| set("channel")) {
            c.channel = v as i32;
        }
        if let Some(v) = self.atten.filter(|_| set("atten")) {
            c.bb_atten = v as i32;
        }
        if let Some(v) = self.amp.filter(|_| set("amp")) {
            c.bb_amp = v as i32;
        }
        if let Some(v) = self.ext_ref.filter(|_| set("ext_ref")) {
            c.ext_ref = v;
        }
        if let Some(v) = self.bias_tee.filter(|_| set("bias_tee")) {
            c.bias_tee = v;
        }
        if let Some(v) = self.ppm.filter(|_| set("ppm")) {
            c.ppm = v as i32;
        }
        if let Some(v) = self.direct_sampling.filter(|_| set("direct_sampling")) {
            c.direct_sampling = v as i32;
        }
    }
}

/// Spaces up to column `to`, at least `least`.
fn pad(s: &mut BString, least: usize, to: usize) {
    let n = to.max(s.len() + least);
    s.resize(n, b' ');
}
/// "name = value", the value from column 21, then "# comment" from column 42.
fn file_line(out: &mut BString, name: &str, value: &BStr, comment: &str, commented: bool) {
    let mut s = BString::from(if commented { format!("# {name}") } else { name.into() });
    pad(&mut s, 1, 20);
    s.push_str("= ");
    s.push_str(value);
    if !comment.is_empty() {
        pad(&mut s, 1, 41);
        s.push_str("# ");
        s.push_str(comment);
    }
    out.push_str(s);
    out.push_byte(b'\n');
}
/// In quotes when it has "#", a quote, a backslash or spaces at an end.
fn quoted(v: &BString) -> BString {
    if !v.iter().any(|c| b"#\"\\".contains(c)) && trim(v).len() == v.len() {
        return v.clone();
    }
    let mut q = BString::from("\"");
    for &c in v.iter() {
        if matches!(c, b'"' | b'\\') {
            q.push_byte(b'\\');
        }
        q.push_byte(c);
    }
    q.push_byte(b'"');
    q
}

/// Each comma-separated item of `want` is one of `have`.
fn args_contain(have: &str, want: &[u8]) -> bool {
    want.split_str(",").map(trim).all(|w| w.is_empty() || have.split(',').any(|h| h.as_bytes() == w))
}
/// The same driver, and the model fits: "b205" fits "B205mini" (USRP models by prefix), a
/// Sidekiq part must be equal, and "usrp", "bb60", "sidekiq", "rtlsdr" and "sim" fit every
/// device of their driver.
fn type_fits(kind: &[u8], d: &DeviceInfo) -> bool {
    if sdr_driver(kind) != Some(&d.driver) || (d.product.is_empty() && d.args.is_empty()) {
        return false; // (or "none detected")
    }
    let kind = kind.to_ascii_lowercase();
    if ["usrp", "bb60", "sidekiq", "rtlsdr", "sim"].iter().any(|t| kind == t.as_bytes()) {
        return true;
    }
    let model = d.product.replace(['.', ' '], "").to_ascii_lowercase(); // "M.2-2280" -> "m2-2280"
    if d.driver == "skiq" {
        model.as_bytes() == kind
    } else {
        model.as_bytes().starts_with(&kind)
    }
}
/// Whether the listed device is the one that --device DRIVER:ARGS names.
pub fn same_device(d: &DeviceInfo, driver: &str, args: &str) -> bool {
    let serial = args.strip_prefix("serial=").unwrap_or(args);
    d.driver == driver
        && !(d.product.is_empty() && d.args.is_empty())
        && (args.is_empty()
            || args_contain(&d.args, args.as_bytes())
            || (!d.serial.is_empty() && serial.eq_ignore_ascii_case(&d.serial)))
}

// ---- where the file is ----------------------------------------------------------------

/// The config folder: it holds wvt.conf and the message formats (zmq_*.ini). wvt uses the
/// first of these that exists, and only that one: --config-dir, config/ next to the
/// program, config/ in the folder above it (the repository's, from build/), and
/// ~/.config/wvt (Windows: %APPDATA%\wvt).
#[derive(Debug, Clone, Default)]
pub struct Dir {
    /// Empty: there is no folder.
    pub path: BString,
    pub why: &'static str,
}
fn is_dir(p: &[u8]) -> bool {
    os::to_path(p).is_dir()
}
/// `None`: there is no home folder.
fn home_dir() -> Option<BString> {
    Some(os::user_config_dir()).filter(|d| !d.starts_with(b"~") && is_dir(d))
}
impl Dir {
    /// `program`: the folder of the program.
    pub fn find(option: Option<&BStr>, program: Option<&BStr>) -> Result<Dir, String> {
        if let Some(o) = option.filter(|o| !o.is_empty()) {
            let path = expand_home(o);
            if !is_dir(&path) {
                return Err(format!("--config-dir {o}: no such folder"));
            }
            return Ok(Dir { path, why: "--config-dir" });
        }
        if let Some(p) = program {
            let next = os::join(p, "config");
            if is_dir(&next) {
                return Ok(Dir { path: next, why: "next to the program" });
            }
            let above = os::join(p, "../config");
            if is_dir(&above) {
                return Ok(Dir { path: os::canonical(&above), why: "above the program" });
            }
        }
        Ok(home_dir().map_or_else(Dir::default, |path| Dir { path, why: "home folder" }))
    }
    /// Says that files in ~/.config/wvt are not used, when that is so.
    pub fn unused_note(&self) -> Option<String> {
        let home = home_dir().filter(|h| !self.path.is_empty() && os::canonical(h) != os::canonical(&self.path))?;
        let mut files = os::list_files(&home, "zmq_", ".ini");
        if os::to_path(&os::join(&home, "wvt.conf")).is_file() {
            files.insert(0, "wvt.conf".into());
        }
        if files.is_empty() {
            return None;
        }
        let mut list = files.iter().take(3).map(|f| f.to_string()).collect::<Vec<_>>().join(", ");
        if files.len() > 3 {
            list += ", ...";
        }
        let (path, why) = (&self.path, self.why);
        Some(format!("{home} is not used ({list}), because wvt uses the config folder {path} ({why})"))
    }
}

/// The options that say where the configuration is. They are read before the log starts.
#[derive(Debug, Default, PartialEq)]
pub struct FileArgs {
    pub file: Option<BString>,
    pub dir: Option<BString>,
    pub none: bool,
}
impl FileArgs {
    /// Takes --config FILE, --config-dir DIR (also with "=") and --no-config out of `args`
    /// (`args[0]` is the program).
    pub fn take(args: &mut Vec<OsString>) -> Result<FileArgs, String> {
        let mut found = FileArgs::default();
        let mut rest = Vec::with_capacity(args.len());
        let mut it = std::mem::take(args).into_iter();
        rest.extend(it.next());
        while let Some(arg) = it.next() {
            let a = bytes(&arg);
            if a == "--no-config" {
                found.none = true;
                continue;
            }
            let (name, value) =
                a.split_once_str("=").map_or((a.as_slice(), None), |(n, v)| (n, Some(BString::from(v))));
            let (name, what, to) = match name {
                b"--config" => ("--config", "file", &mut found.file),
                b"--config-dir" => ("--config-dir", "folder", &mut found.dir),
                _ => {
                    rest.push(arg);
                    continue;
                }
            };
            let value = value.map_or_else(|| it.next().map(|v| bytes(&v)), |v| Some(v).filter(|v| !v.is_empty()));
            *to = Some(value.ok_or_else(|| format!("{name} wants a {what}"))?);
        }
        *args = rest;
        Ok(found)
    }
    /// The file to read, and whether the user named it (then a missing one is an error).
    pub fn path(&self, dir: &Dir) -> Option<(BString, bool)> {
        let env = std::env::var_os("WVT_CONFIG").map(|v| bytes(&v));
        if let Some(f) = [self.file.clone(), env].into_iter().flatten().find(|f| !f.is_empty()) {
            return Some((expand_home(&f), true));
        }
        (!dir.path.is_empty()).then(|| (os::join(&dir.path, "wvt.conf"), false))
    }
}

#[cfg(test)]
mod tests;
