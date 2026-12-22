//! File sessions (issue #76): the state of the file viewer in a JSON file
//! (.wvtsession.json), so that a person can go back to the same recording,
//! view, plot settings and channel later.
use crate::format::{parse_format_name, FormatParams};
use crate::marker::{MeasPlot, PointMarker};
use bstr::{BStr, BString, ByteSlice};
use std::io::Write;
use wvt_common::json::{self, Json};
use wvt_common::os::{self, error_text, expand_home, to_path};

/// Session files are a few kB; anything larger is a recording.
const MAX_BYTES: u64 = 4 << 20;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Bookmark {
    pub name: BString,
    pub t0: f64,
    pub t1: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    /// The recording's absolute path.
    pub file: BString,
    /// The path from the session file's folder, tried first, so that a folder
    /// with the recording and its session can be moved. Empty = none.
    pub file_rel: BString,
    pub fp: FormatParams,
    pub rate: f64,
    pub fc: f64,
    /// The time segment in s (-1 = file start / end).
    pub seg0: f64,
    pub seg1: f64,

    /// The view: time in s, frequency in absolute Hz.
    pub t0: f64,
    pub t1: f64,
    pub f0: f64,
    pub f1: f64,
    pub rel_freq: bool,

    pub nfft: i32,
    pub window: BString,
    pub overlap_pct: f64,
    pub avg: i32,
    pub max_rows: i32,
    pub max_cols: i32,
    pub db_min: f64,
    pub db_max: f64,
    pub auto_db: bool,
    pub colormap: BString,
    pub show_peak: bool,

    pub left_frac: f64,
    pub spec_frac: f64,
    pub plot_h: f64,
    pub show_overview: bool,
    pub show_iq: bool,
    pub show_am: bool,
    pub show_fm: bool,
    pub show_pm: bool,
    pub show_annotations: bool,
    pub auto_y: [bool; 4],

    pub chan_enable: bool,
    pub chan_offset: f64,
    pub chan_bw: f64,
    pub taps: i32,
    pub decim: i32,
    pub am_mode: i32,
    pub am_smooth: i32,
    pub fm_smooth: i32,
    pub pm_mode: i32,
    pub pm_smooth: i32,
    pub fm_relative: bool,
    pub pm_degrees: bool,
    pub squelch: bool,
    pub squelch_db: f64,

    pub t_markers: bool,
    pub f_markers: bool,
    pub tm1: f64,
    pub tm2: f64,
    pub fm1: f64,
    pub fm2: f64,
    /// The point markers (issue #80) are shown.
    pub points: bool,
    pub pt: [PointMarker; 2],
    pub bookmarks: Vec<Bookmark>,

    /// The Analysis window (issue #111), an object that the App reads. Null = none.
    pub analysis: Json,
    /// The Suppression window (issue #161). Null = none.
    pub suppress: Json,
}

impl Default for Session {
    fn default() -> Self {
        Session {
            file: BString::default(),
            file_rel: BString::default(),
            fp: FormatParams::default(),
            rate: 1e6,
            fc: 0.0,
            seg0: -1.0,
            seg1: -1.0,
            t0: 0.0,
            t1: 0.0,
            f0: 0.0,
            f1: 0.0,
            rel_freq: false,
            nfft: 1024,
            window: "Blackman-Harris".into(),
            overlap_pct: 50.0,
            avg: 1,
            max_rows: 1024,
            max_cols: 2048,
            db_min: -110.0,
            db_max: -20.0,
            auto_db: true,
            colormap: "Viridis".into(),
            show_peak: true,
            left_frac: 0.45,
            spec_frac: 0.25,
            plot_h: 0.0,
            show_overview: true,
            show_iq: true,
            show_am: true,
            show_fm: true,
            show_pm: true,
            show_annotations: true,
            auto_y: [true; 4],
            chan_enable: false,
            chan_offset: 0.0,
            chan_bw: 100e3,
            taps: 0,
            decim: 0,
            am_mode: 0,
            am_smooth: 1,
            fm_smooth: 1,
            pm_mode: 1,
            pm_smooth: 1,
            fm_relative: false,
            pm_degrees: false,
            squelch: false,
            squelch_db: -60.0,
            t_markers: false,
            f_markers: false,
            tm1: 0.0,
            tm2: 0.0,
            fm1: 0.0,
            fm2: 0.0,
            points: false,
            pt: [PointMarker::default(); 2],
            bookmarks: Vec::new(),
            analysis: Json::Null,
            suppress: Json::Null,
        }
    }
}

/// "rec.sigmf-meta" -> "rec.wvtsession.json", beside the recording.
pub fn default_path(recording: &[u8]) -> BString {
    let sigmf = [&b".sigmf-meta"[..], b".sigmf-data", b".sigmf"]
        .into_iter()
        .find_map(|ext| recording.strip_suffix(ext).filter(|s| !s.is_empty()));
    let stem = sigmf.unwrap_or_else(|| {
        // A dot in the folder, or at the start of the name, is not an extension.
        let name = os::last_sep(recording).map_or(0, |s| s + 2);
        recording.rfind_byte(b'.').filter(|&dot| dot >= name).map_or(recording, |dot| &recording[..dot])
    });
    [stem, b".wvtsession.json"].concat().into()
}

/// True if `path` is a wvt session file: a small JSON object with "wvt_session".
pub fn is_session_file(path: &[u8]) -> bool {
    let full = expand_home(path);
    let small = |m: std::fs::Metadata| m.is_file() && (2..=MAX_BYTES).contains(&m.len());
    if !std::fs::metadata(to_path(&full)).is_ok_and(small) {
        return false;
    }
    let Ok(text) = std::fs::read(to_path(&full)) else { return false };
    let first = text.iter().find(|c| !b" \t\r\n".contains(c));
    first == Some(&b'{') && json::parse(&text).is_ok_and(|v| v.get("wvt_session").is_some())
}

impl Session {
    pub fn to_json(&self) -> Vec<u8> {
        let s = self;
        let n = json::number;
        let q = |t: &[u8]| json::quote(t);
        let mut j = Vec::new();
        // Writing to a Vec cannot fail. A BString is written byte for byte only
        // through write_all, so the texts are separate pieces.
        macro_rules! put {
            ($($a:tt)*) => { write!(j, $($a)*).expect("a Vec takes every write") };
        }
        macro_rules! text {
            ($t:expr) => {
                j.extend_from_slice(&q($t))
            };
        }
        put!("{{\n  \"wvt_session\": 1,\n  \"recording\": {{\"path\": ");
        text!(&s.file);
        put!(", \"relative_path\": ");
        text!(&s.file_rel);
        put!(
            ", \"datatype\": \"{}\", \"header_bytes\": {}, \"swap_iq\": {},\n                \"sample_rate\": {}, \
             \"center_freq\": {}, \"segment_s\": [{}, {}]}},\n",
            s.fp.datatype(),
            s.fp.header_bytes,
            s.fp.swap_iq,
            n(s.rate),
            n(s.fc),
            n(s.seg0),
            n(s.seg1)
        );
        put!(
            "  \"view\": {{\"t0_s\": {}, \"t1_s\": {}, \"f0_hz\": {}, \"f1_hz\": {}, \"relative_freq\": {}}},\n",
            n(s.t0),
            n(s.t1),
            n(s.f0),
            n(s.f1),
            s.rel_freq
        );
        put!("  \"waterfall\": {{\"nfft\": {}, \"window\": ", s.nfft);
        text!(&s.window);
        put!(
            ", \"overlap_pct\": {}, \"avg\": {}, \"max_rows\": {}, \"max_cols\": {},\n                \"db_min\": {}, \
             \"db_max\": {}, \"auto_db\": {}, \"colormap\": ",
            n(s.overlap_pct),
            s.avg,
            s.max_rows,
            s.max_cols,
            n(s.db_min),
            n(s.db_max),
            s.auto_db
        );
        text!(&s.colormap);
        put!(", \"show_peak\": {}}},\n", s.show_peak);
        put!(
            "  \"layout\": {{\"left_frac\": {}, \"spectrum_frac\": {}, \"plot_height\": {}, \"overview\": {}, \
             \"iq\": {}, \"am\": {}, \"fm\": {}, \"pm\": {}, \"annotations\": {},\n             \
             \"auto_y\": [{}, {}, {}, {}]}},\n",
            n(s.left_frac),
            n(s.spec_frac),
            n(s.plot_h),
            s.show_overview,
            s.show_iq,
            s.show_am,
            s.show_fm,
            s.show_pm,
            s.show_annotations,
            s.auto_y[0],
            s.auto_y[1],
            s.auto_y[2],
            s.auto_y[3]
        );
        put!(
            "  \"channel\": {{\"enabled\": {}, \"offset_hz\": {}, \"bandwidth_hz\": {}, \"taps\": {}, \"decim\": {},\n              \
             \"am_mode\": {}, \"am_smooth\": {}, \"fm_smooth\": {}, \"fm_relative\": {}, \"pm_mode\": {}, \
             \"pm_smooth\": {}, \"pm_degrees\": {},\n              \"squelch\": {}, \"squelch_db\": {}}},\n",
            s.chan_enable,
            n(s.chan_offset),
            n(s.chan_bw),
            s.taps,
            s.decim,
            s.am_mode,
            s.am_smooth,
            s.fm_smooth,
            s.fm_relative,
            s.pm_mode,
            s.pm_smooth,
            s.pm_degrees,
            s.squelch,
            n(s.squelch_db)
        );
        put!(
            "  \"markers\": {{\"time\": {}, \"t1_s\": {}, \"t2_s\": {}, \"freq\": {}, \"f1_hz\": {}, \"f2_hz\": {}}},\n",
            s.t_markers,
            n(s.tm1),
            n(s.tm2),
            s.f_markers,
            n(s.fm1),
            n(s.fm2)
        );
        // Only the markers that are set, and only the values their plot has.
        put!("  \"points\": {{\"shown\": {}", s.points);
        for (k, p) in s.pt.iter().enumerate() {
            let Some(plot) = p.plot else { continue };
            put!(", \"p{}\": {{\"plot\": \"{}\"", k + 1, plot.name());
            if plot.has_time() {
                put!(", \"t_s\": {}", n(p.t));
            }
            if plot.has_freq() {
                put!(", \"f_hz\": {}", n(p.f));
            }
            put!("}}");
        }
        put!("}},\n  \"bookmarks\": [");
        for (i, b) in s.bookmarks.iter().enumerate() {
            put!("{}\n    {{\"name\": ", if i > 0 { "," } else { "" });
            text!(&b.name);
            put!(", \"t0_s\": {}, \"t1_s\": {}}}", n(b.t0), n(b.t1));
        }
        put!("{}", if s.bookmarks.is_empty() { "]" } else { "\n  ]" });
        for (key, v) in [("analysis", &s.analysis), ("suppress", &s.suppress)] {
            if v.is_object() {
                put!(",\n  \"{key}\": ");
                json::write_into(v, &mut j);
            }
        }
        put!("\n}}\n");
        j
    }

    /// `session_path` makes the relative recording path absolute.
    pub fn from_json(text: &[u8], session_path: &[u8]) -> Result<Session, String> {
        let v = json::parse(text)?;
        let rec = v.get("recording").filter(|r| r.is_object());
        let (Some(_), Some(rec)) = (v.get("wvt_session"), rec) else {
            return Err("not a wvt session file".into());
        };
        let version = v.integer("wvt_session", 1, 1000, 1).unwrap_or(0);
        if version != 1 {
            return Err(format!("session file version {version} is newer than this wvt (1)"));
        }
        let mut o = Session { file: rec.string("path"), file_rel: rec.string("relative_path"), ..Session::default() };
        if o.file.is_empty() && o.file_rel.is_empty() {
            return Err("the session names no recording".into());
        }
        if !o.file_rel.is_empty() && !os::is_absolute(&o.file_rel) {
            let full = os::absolute(&expand_home(session_path));
            o.file_rel = os::join(os::dir_name(&full), &o.file_rel);
        }
        let datatype = rec.get("datatype").and_then(Json::as_str).unwrap_or(BStr::new("cf32_le"));
        (o.fp.fmt, o.fp.big_endian) =
            parse_format_name(datatype).ok_or_else(|| format!("unknown datatype {}", rec.string("datatype")))?;
        o.fp.swap_iq = rec.boolean("swap_iq", false);
        o.fp.header_bytes =
            rec.integer("header_bytes", 0, 1 << 53, 0).ok_or("header_bytes must be a whole number, 0 or more")?;
        // The values that a file leaves out keep their defaults.
        let set = |obj: &Json, key: &str, v: &mut f64| *v = obj.number(key, *v);
        let flag = |obj: &Json, key: &str, v: &mut bool| *v = obj.boolean(key, *v);
        let whole = |obj: &Json, key: &str, lo: i32, hi: i32, v: &mut i32| -> Result<(), String> {
            let x = obj.integer(key, lo.into(), hi.into(), (*v).into());
            *v = x.ok_or_else(|| format!("{key} must be a whole number from {lo} to {hi}"))? as i32;
            Ok(())
        };
        set(rec, "sample_rate", &mut o.rate);
        set(rec, "center_freq", &mut o.fc);
        if !(o.rate > 0.0 && o.fc.is_finite()) {
            return Err("the sample rate must be more than 0".into());
        }
        if let Some([a, b]) = rec.get("segment_s").and_then(Json::as_array) {
            o.seg0 = a.as_f64().unwrap_or(0.0);
            o.seg1 = b.as_f64().unwrap_or(0.0);
        }
        if let Some(w) = v.get("view") {
            set(w, "t0_s", &mut o.t0);
            set(w, "t1_s", &mut o.t1);
            set(w, "f0_hz", &mut o.f0);
            set(w, "f1_hz", &mut o.f1);
            flag(w, "relative_freq", &mut o.rel_freq);
        }
        if let Some(w) = v.get("waterfall") {
            whole(w, "nfft", 16, 1 << 20, &mut o.nfft)?;
            whole(w, "avg", 1, 1 << 16, &mut o.avg)?;
            whole(w, "max_rows", 16, 1 << 16, &mut o.max_rows)?;
            whole(w, "max_cols", 16, 1 << 16, &mut o.max_cols)?;
            let text = |key: &str, v: &mut BString| {
                if let Some(t) = w.get(key).and_then(Json::as_str) {
                    *v = t.into();
                }
            };
            text("window", &mut o.window);
            text("colormap", &mut o.colormap);
            set(w, "overlap_pct", &mut o.overlap_pct);
            set(w, "db_min", &mut o.db_min);
            set(w, "db_max", &mut o.db_max);
            flag(w, "auto_db", &mut o.auto_db);
            flag(w, "show_peak", &mut o.show_peak);
        }
        if let Some(l) = v.get("layout") {
            set(l, "left_frac", &mut o.left_frac);
            set(l, "spectrum_frac", &mut o.spec_frac);
            set(l, "plot_height", &mut o.plot_h);
            flag(l, "overview", &mut o.show_overview);
            flag(l, "annotations", &mut o.show_annotations);
            flag(l, "iq", &mut o.show_iq);
            flag(l, "am", &mut o.show_am);
            flag(l, "fm", &mut o.show_fm);
            flag(l, "pm", &mut o.show_pm);
            if let Some([a, b, c, d]) = l.get("auto_y").and_then(Json::as_array) {
                o.auto_y = [a, b, c, d].map(|x| x.as_bool().unwrap_or(true));
            }
        }
        if let Some(c) = v.get("channel") {
            whole(c, "taps", 0, 1 << 20, &mut o.taps)?;
            whole(c, "decim", 0, 1 << 20, &mut o.decim)?;
            whole(c, "am_mode", 0, 2, &mut o.am_mode)?;
            whole(c, "pm_mode", 0, 2, &mut o.pm_mode)?;
            whole(c, "am_smooth", 1, 1 << 16, &mut o.am_smooth)?;
            whole(c, "fm_smooth", 1, 1 << 16, &mut o.fm_smooth)?;
            whole(c, "pm_smooth", 1, 1 << 16, &mut o.pm_smooth)?;
            flag(c, "enabled", &mut o.chan_enable);
            set(c, "offset_hz", &mut o.chan_offset);
            set(c, "bandwidth_hz", &mut o.chan_bw);
            flag(c, "fm_relative", &mut o.fm_relative);
            flag(c, "pm_degrees", &mut o.pm_degrees);
            flag(c, "squelch", &mut o.squelch);
            set(c, "squelch_db", &mut o.squelch_db);
        }
        if let Some(m) = v.get("markers") {
            flag(m, "time", &mut o.t_markers);
            set(m, "t1_s", &mut o.tm1);
            set(m, "t2_s", &mut o.tm2);
            flag(m, "freq", &mut o.f_markers);
            set(m, "f1_hz", &mut o.fm1);
            set(m, "f2_hz", &mut o.fm2);
        }
        if let Some(p) = v.get("points") {
            flag(p, "shown", &mut o.points);
            for (key, pt) in ["p1", "p2"].into_iter().zip(&mut o.pt) {
                if let Some(q) = p.get(key).filter(|q| q.is_object()) {
                    pt.plot = MeasPlot::from_name(&q.string("plot")); // an unknown plot: not set
                    set(q, "t_s", &mut pt.t);
                    set(q, "f_hz", &mut pt.f);
                }
            }
        }
        for b in v.get("bookmarks").and_then(Json::as_array).unwrap_or_default() {
            o.bookmarks.push(Bookmark { name: b.string("name"), t0: b.number("t0_s", 0.0), t1: b.number("t1_s", 0.0) });
        }
        let object = |key: &str| v.get(key).filter(|a| a.is_object()).cloned().unwrap_or_default();
        o.analysis = object("analysis");
        o.suppress = object("suppress");
        Ok(o)
    }

    /// Writes through a temporary file and a rename. An existing file is
    /// replaced only if `overwrite`.
    pub fn save(&self, path: &[u8], overwrite: bool) -> Result<(), String> {
        let full = expand_home(path);
        if !overwrite && to_path(&full).exists() {
            return Err(format!("{full} exists"));
        }
        // The recording's path from the session's folder, when it is in that
        // folder or below it. The file keeps '/' as the separator, so that a
        // session from Windows opens on Linux and macOS too.
        let abs = os::absolute(&full);
        let mut rel = os::path_below(&self.file, os::dir_name(&abs)).unwrap_or_default().to_vec();
        rel.iter_mut().filter(|c| **c == os::SEP).for_each(|c| *c = b'/');
        let out = Session { file_rel: rel.into(), ..self.clone() };
        os::replace_file(&full, &out.to_json())
    }

    pub fn load(path: &[u8]) -> Result<Session, String> {
        let full = expand_home(path);
        let text = std::fs::read(to_path(&full)).map_err(|e| format!("cannot open {full}: {}", error_text(&e)))?;
        Session::from_json(&text, &full).map_err(|e| format!("{full}: {e}"))
    }

    /// The recording to open: `file_rel` if it exists, else `file`.
    pub fn recording(&self) -> &BStr {
        let rel = !self.file_rel.is_empty() && to_path(&self.file_rel).exists();
        if rel {
            self.file_rel.as_ref()
        } else {
            self.file.as_ref()
        }
    }
}
