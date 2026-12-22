//! Chain files (*.wvtchain.json): the items, the loop count, the start delay,
//! and the generator's rate and center frequency. A recording in the chain
//! file's folder, or below it, is stored relative to it, so the folder can move.
use crate::params::{ChainItem, GenMode, WaveformParams};
use bstr::BStr;
use std::fs::File;
use std::io::Write;
use wvt_common::json::{self, Json};
use wvt_common::num::fmt_si;
use wvt_common::os::{self, error_text, expand_home, to_path};
use wvt_io::format::parse_format_name;
use wvt_io::meta::guess_meta;

/// A chain item for a recording, from its metadata, and a note for people:
/// where the settings came from, and anything that did not fit. The offset
/// puts it at its recorded frequency, or at 0 when that is outside the band.
pub fn make_item(path: &[u8], p: &WaveformParams) -> (ChainItem, String) {
    let g = guess_meta(&expand_home(path));
    let mut c = ChainItem { path: g.data_path.clone(), file_rate: g.rate.unwrap_or(0.0), ..ChainItem::default() };
    g.apply(&mut c.fp);
    let mut note = match g.source.as_str() {
        "" => "no metadata found: set its format and rate".to_string(),
        s => format!("settings from {s}"),
    };
    if let Some(fc) = g.fc {
        if (fc - p.fc).abs() < p.rate / 2.0 {
            c.offset = fc - p.fc;
        } else {
            note +=
                &format!("; its frequency ({}) is outside the band, so it plays at the center", fmt_si(fc, "Hz", 9));
        }
    }
    (c, note)
}

pub fn to_json(p: &WaveformParams, dir: &[u8]) -> Vec<u8> {
    let n = json::number;
    let mut j = Vec::new();
    macro_rules! put {
        ($($a:tt)*) => { write!(j, $($a)*).expect("a Vec takes every write") };
    }
    put!("{{\n  \"wvt_chain\": 1,\n  \"sample_rate\": {},\n  \"center_freq\": {},\n", n(p.rate), n(p.fc));
    put!("  \"loops\": {},\n  \"start_delay_s\": {},\n  \"items\": [", p.chain_loops, n(p.start_delay));
    for (i, c) in p.chain.iter().enumerate() {
        let mut path = os::path_below(&c.path, dir).unwrap_or(&c.path).to_vec();
        if !os::is_absolute(&path) {
            // '/' as the separator, so that the chain file opens on all systems.
            path.iter_mut().filter(|b| **b == os::SEP).for_each(|b| *b = b'/');
        }
        put!("{}\n    {{\"path\": ", if i > 0 { "," } else { "" });
        json::quote_into(&path, &mut j);
        put!(", \"datatype\": \"{}\"", c.fp.datatype());
        if c.fp.swap_iq {
            put!(", \"swap_iq\": true");
        }
        if c.fp.header_bytes != 0 {
            put!(", \"header_bytes\": {}", c.fp.header_bytes);
        }
        put!(", \"file_rate\": {}, \"start_s\": {}, \"length_s\": {}", n(c.file_rate), n(c.start), n(c.len));
        let level = if c.keep_level { "null".into() } else { n(c.amp_db) };
        put!(", \"offset_hz\": {}, \"level_dbfs\": {level}", n(c.offset));
        put!(", \"repeats\": {}, \"gap_after_s\": {}}}", c.repeats, n(c.gap_after));
    }
    put!("\n  ]\n}}\n");
    j
}

pub fn save(path: &[u8], p: &WaveformParams) -> Result<(), String> {
    let full = expand_home(path);
    let j = to_json(p, os::dir_name(&full));
    let cannot = |e: std::io::Error| format!("can't write {full}: {}", error_text(&e));
    let mut f = File::create(to_path(&full)).map_err(cannot)?;
    f.write_all(&j).and_then(|()| os::close(f)).map_err(cannot)
}

/// Sets chain, chain_loops, start_delay, rate, fc and the mode. `p` does not
/// change on an error.
pub fn load(path: &[u8], p: &mut WaveformParams) -> Result<(), String> {
    let full = expand_home(path);
    let text = std::fs::read(to_path(&full)).map_err(|e| format!("can't open {full}: {}", error_text(&e)))?;
    from_json(&text, &full, p).map_err(|e| format!("{full}{e}"))
}

/// The error continues the name of the file (": ..." or " is not ...").
pub fn from_json(text: &[u8], file: &[u8], p: &mut WaveformParams) -> Result<(), String> {
    let v = json::parse(text).map_err(|e| format!(": {e}"))?;
    let (Some(_), Some(items)) = (v.get("wvt_chain"), v.get("items").and_then(Json::as_array)) else {
        return Err(" is not a wvt chain file".into());
    };
    // Counts must be whole numbers that fit. check() says which values make sense.
    let whole = |o: &Json, key: &str, limit: (i64, i64), def: i64, item: &str| {
        o.integer(key, limit.0, limit.1, def).ok_or_else(|| format!(": {item}{key} must be a whole number"))
    };
    const EXACT: (i64, i64) = (-(1 << 53), 1 << 53); // whole numbers that a double holds exactly
    const INT: (i64, i64) = (i32::MIN as i64, i32::MAX as i64);
    let mut chain = Vec::new();
    for it in items {
        let item = format!("item {}: ", chain.len() + 1);
        let mut c = ChainItem { path: it.string("path"), ..ChainItem::default() };
        if c.path.is_empty() {
            return Err(": an item has no path".into());
        }
        if !os::is_absolute(&c.path) && c.path[0] != b'~' {
            c.path = os::join(os::dir_name(file), &c.path);
        }
        c.path = expand_home(&c.path);
        let datatype = it.get("datatype").and_then(Json::as_str).unwrap_or(BStr::new("cf32_le"));
        (c.fp.fmt, c.fp.big_endian) =
            parse_format_name(datatype).ok_or_else(|| format!(": unknown datatype {}", it.string("datatype")))?;
        c.fp.swap_iq = it.boolean("swap_iq", false);
        c.fp.header_bytes = whole(it, "header_bytes", EXACT, 0, &item)?;
        c.repeats = whole(it, "repeats", INT, 1, &item)? as i32;
        c.file_rate = it.number("file_rate", 0.0);
        c.start = it.number("start_s", 0.0);
        c.len = it.number("length_s", 0.0);
        c.offset = it.number("offset_hz", 0.0);
        if let Some(level) = it.get("level_dbfs").and_then(Json::as_f64) {
            c.keep_level = false;
            c.amp_db = level;
        }
        c.gap_after = it.number("gap_after_s", 0.0);
        chain.push(c);
    }
    let loops = whole(&v, "loops", INT, 0, "")? as i32;
    p.chain = chain;
    p.chain_loops = loops;
    p.start_delay = v.number("start_delay_s", 0.0);
    let rate = v.number("sample_rate", 0.0);
    if rate > 0.0 {
        p.rate = rate;
    }
    if v.get("center_freq").is_some() {
        p.fc = v.number("center_freq", 0.0);
    }
    p.mode = GenMode::Chain;
    Ok(())
}

/// The chain-file cases of siggen_check.
#[cfg(test)]
mod tests {
    use super::*;
    use wvt_io::format::{FormatParams, SampleFormat};

    #[test]
    fn round_trip() {
        let t = tempfile::tempdir().unwrap();
        let at = |name: &str| os::join(os::from_path(t.path()), name);
        let item = |path| ChainItem { path, ..ChainItem::default() };
        let p = WaveformParams {
            mode: GenMode::Chain,
            fc: 915e6,
            chain_loops: 5,
            start_delay: 0.25,
            chain: vec![
                ChainItem { start: 1e-4, len: 2e-4, file_rate: 1e6, ..item(at("a.cf32")) },
                ChainItem { keep_level: false, amp_db: -12.5, repeats: 3, gap_after: 1e-3, ..item(at("sub/b.cs16")) },
                ChainItem {
                    offset: -250e3,
                    fp: FormatParams { fmt: SampleFormat::Ci16, header_bytes: 512, swap_iq: true, big_endian: true },
                    ..item("/elsewhere/c.bin".into())
                },
            ],
            ..WaveformParams::default()
        };
        let file = at("x.wvtchain.json");
        save(&file, &p).unwrap();
        let text = std::fs::read_to_string(os::to_path(&file)).unwrap();
        assert!(text.contains("\"path\": \"a.cf32\"") && text.contains("\"path\": \"sub/b.cs16\""));
        let mut r = WaveformParams::default();
        load(&file, &mut r).unwrap();
        assert_eq!(r, p);
        assert!(load(&at("none.wvtchain.json"), &mut r).is_err());
        assert_eq!(r, p, "an error changes nothing");
    }

    #[test]
    fn bad_numbers() {
        let load = |item: &str, top: &str| {
            let t = format!(r#"{{"wvt_chain": 1{top}, "items": [{{"path": "a.cf32"{item}}}]}}"#);
            let mut p = WaveformParams::default();
            from_json(t.as_bytes(), b"/d/x.json", &mut p).map(|()| p)
        };
        let p = load(r#", "header_bytes": -65536"#, "").unwrap();
        assert_eq!((p.chain[0].fp.header_bytes, p.chain[0].path.to_string()), (-65536, "/d/a.cf32".into()));
        assert!(!p.check().ok(), "a negative header loads, then the check rejects it (issue #39)");
        assert_eq!(load(r#", "repeats": 1e30"#, "").unwrap_err(), ": item 1: repeats must be a whole number");
        assert!(load(r#", "header_bytes": 1.5"#, "").is_err());
        assert_eq!(load("", r#", "loops": -1e300"#).unwrap_err(), ": loops must be a whole number");
    }

    #[test]
    fn items_from_names() {
        let p = WaveformParams { fc: 915e6, rate: 2e6, ..WaveformParams::default() };
        let (c, note) = make_item(b"/none/x_2MSps_915.5MHz.cs16", &p);
        assert_eq!((c.file_rate, c.offset, c.fp.fmt), (2e6, 0.5e6, SampleFormat::Ci16));
        assert_eq!(note, "settings from file name and extension");
        let (c, note) = make_item(b"/none/x_100MHz.cs16", &p);
        assert!(c.offset == 0.0 && note.contains("(100 MHz) is outside the band"));
    }
}
