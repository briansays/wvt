//! The port of tools/session_check.cpp.
use bstr::{BString, ByteSlice};
use wvt_common::json::{self, Json};
use wvt_common::os;
use wvt_io::format::{FormatParams, SampleFormat};
use wvt_io::marker::{MeasPlot, PointMarker};
use wvt_io::session::{default_path, is_session_file, Bookmark, Session};

fn sample(file: &[u8]) -> Session {
    let object = |t: &str| json::parse(t.as_bytes()).unwrap();
    let mark = |name: &str, t0, t1| Bookmark { name: name.into(), t0, t1 };
    Session {
        file: file.into(),
        file_rel: BString::default(),
        fp: FormatParams { fmt: SampleFormat::Ci16, header_bytes: 512, swap_iq: true, big_endian: true },
        rate: 2.4e6,
        fc: 915.123456789e6,
        seg0: 1.5,
        seg1: 9.25,
        t0: 2.000125,
        t1: 2.5,
        f0: 914.5e6,
        f1: 915.7e6,
        rel_freq: true,
        nfft: 4096,
        window: "Hann".into(),
        overlap_pct: 75.0,
        avg: 3,
        max_rows: 512,
        max_cols: 1000,
        db_min: -95.5,
        db_max: -12.25,
        auto_db: false,
        colormap: "Plasma".into(),
        show_peak: false,
        left_frac: 0.6,
        spec_frac: 0.3,
        plot_h: 140.0,
        show_overview: false,
        show_iq: false,
        show_am: false,
        show_fm: false,
        show_pm: false,
        show_annotations: false,
        auto_y: [true, true, false, true],
        chan_enable: true,
        chan_offset: -250e3,
        chan_bw: 12.5e3,
        taps: 255,
        decim: 16,
        am_mode: 2,
        am_smooth: 4,
        fm_smooth: 5,
        pm_mode: 0,
        pm_smooth: 6,
        fm_relative: true,
        pm_degrees: true,
        squelch: true,
        squelch_db: -72.5,
        t_markers: true,
        f_markers: true,
        tm1: 2.1,
        tm2: 2.3,
        fm1: 914.9e6,
        fm2: 915.2e6,
        points: true,
        pt: [
            PointMarker { plot: Some(MeasPlot::Waterfall), t: 2.15, f: 915.01e6 },
            PointMarker { plot: Some(MeasPlot::Fm), t: 2.25, f: 0.0 },
        ],
        bookmarks: vec![mark("burst \"A\"", 2.0, 2.1), mark("tail", 8.0, 9.0)],
        analysis: object(r#"{"open": true, "pulses": {"threshold_db": 9.5}, "x": [1, null, "a\"b"]}"#),
        suppress: object(r#"{"open": true, "scope": "segment", "attenuation_db": "full"}"#),
    }
}

#[test]
fn names() {
    assert_eq!(default_path(b"/d/cap.sigmf-meta"), "/d/cap.wvtsession.json");
    assert_eq!(default_path(b"/d/rec_915MHz.cs16"), "/d/rec_915MHz.wvtsession.json");
    assert_eq!(default_path(b"/d.x/noext"), "/d.x/noext.wvtsession.json");
}

#[test]
fn files() {
    let t = tempfile::tempdir().unwrap();
    let dir = os::from_path(t.path());
    // Part by part: Windows has another separator.
    let at = |name: &str| name.split('/').fold(dir.clone(), os::join);
    let write = |name: &str, b: &[u8]| std::fs::write(os::to_path(&at(name)), b).unwrap();
    std::fs::create_dir(t.path().join("caps")).unwrap();
    let rec = at("caps/rec_915MHz.cs16");
    write("caps/rec_915MHz.cs16", &[1; 4096]);

    let sess = at("caps/rec.wvtsession.json");
    let s = sample(&rec);
    s.save(&sess, false).unwrap();
    let r = Session::load(&sess).unwrap();
    assert_eq!(r.recording(), rec);
    assert_eq!(r, Session { file_rel: rec.clone(), ..s.clone() }, "every value read back is the same");
    let text = std::fs::read(os::to_path(&sess)).unwrap();
    assert!(text.contains_str("\"relative_path\": \"rec_915MHz.cs16\""));

    assert!(is_session_file(&sess));
    assert!(!is_session_file(&rec));
    write("caps/rec.sigmf-meta", br#"{"global": {"core:datatype": "ci16_le"}, "captures": []}"#);
    assert!(!is_session_file(&at("caps/rec.sigmf-meta")));
    write("caps/brace.bin", &[b"{".to_vec(), vec![0x7f; 1000]].concat());
    assert!(!is_session_file(&at("caps/brace.bin")));
    assert!(!is_session_file(&at("none.json")));

    assert!(s.save(&sess, false).unwrap_err().contains("exists"));
    s.save(&sess, true).unwrap();

    std::fs::rename(t.path().join("caps"), t.path().join("moved")).unwrap();
    let r = Session::load(&at("moved/rec.wvtsession.json")).unwrap();
    assert_eq!(r.recording(), at("moved/rec_915MHz.cs16"));
}

#[test]
fn bad_files() {
    let load = |t: &str| Session::from_json(t.as_bytes(), b"/x.wvtsession.json");
    let with = |more: &str| {
        load(&format!(r#"{{"wvt_session": 1, "recording": {{"path": "/x.cf32", "sample_rate": 1e6}}{more}}}"#))
    };
    assert!(load(r#"{"wvt_chain": 1, "recording": {"path": "/x.cf32", "sample_rate": 1e6}}"#).is_err());
    let newer = load(r#"{"wvt_session": 2, "recording": {"path": "/x.cf32", "sample_rate": 1e6}}"#);
    assert!(newer.unwrap_err().contains("newer"));
    assert!(load(r#"{"wvt_session": 1, "recording": {"sample_rate": 1e6}}"#).is_err());
    assert!(load(r#"{"wvt_session": 1, "recording": {"path": "/x", "sample_rate": 0}}"#).is_err());
    assert!(
        load(r#"{"wvt_session": 1, "recording": {"path": "/x", "datatype": "ri16_le", "sample_rate": 1e6}}"#).is_err()
    );
    let e = with(r#", "waterfall": {"nfft": 1e30}"#).unwrap_err();
    assert_eq!(e, "nfft must be a whole number from 16 to 1048576");
    assert_eq!(with("").unwrap(), Session { file: "/x.cf32".into(), ..Session::default() });
    let r = with(r#", "points": {"shown": true, "p1": {"plot": "xyz", "t_s": 1}}"#).unwrap();
    assert!(r.points && r.pt[0].plot.is_none());
    assert_eq!(with(r#", "analysis": [1]"#).unwrap().analysis, Json::Null);
}
