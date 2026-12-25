//! The file cases of os_check, segment_check, siggen_check and live_check:
//! IqFile, the SigMF annotations and the recorder.
use bstr::{BString, ByteSlice};
use std::sync::Arc;
use std::time::Duration;
use wvt_common::json::{self, Json};
use wvt_common::os;
use wvt_common::sample_ring::SampleRing;
use wvt_io::bluefile::Header;
use wvt_io::container::{BlueLayout, FileContainer};
use wvt_io::format::{encode, FormatParams, SampleFormat};
use wvt_io::iq_file::IqFile;
use wvt_io::meta::{guess_meta, SigmfAnnotation};
use wvt_io::recorder::{OutputName, RecordConfig, RecordSource, Recorder, StartTime};
use wvt_io::sigmf_annotate::{meta_path, replace_annotations};

struct Dir(tempfile::TempDir);
impl Dir {
    fn new() -> Self {
        Dir(tempfile::tempdir().unwrap())
    }
    fn at(&self, name: &str) -> BString {
        os::join(os::from_path(self.0.path()), name)
    }
}
fn read(p: &[u8]) -> Vec<u8> {
    std::fs::read(os::to_path(p)).unwrap()
}
fn exists(p: &[u8]) -> bool {
    os::to_path(p).exists()
}

#[test]
fn large_sparse_file() {
    let d = Dir::new();
    let p = d.at("large.cf32");
    let size = 5u64 << 30;
    let f = std::fs::File::create(os::to_path(&p)).unwrap();
    if let Err(e) = f.set_len(size) {
        eprintln!("skipped: cannot make a 5 GiB file here: {e}");
        return;
    }
    let f = IqFile::open(&p).unwrap();
    let fp = FormatParams::default();
    let n = f.num_samples(&fp);
    assert_eq!((f.size_bytes(), n), (size, (size / 8) as i64));
    let mut s = [[1f32; 2]; 4];
    f.read(&fp, n - 2, &mut s);
    assert_eq!(s, [[0.0; 2]; 4]);
}

#[test]
fn odd_files_and_ranges() {
    let d = Dir::new();
    let p = d.at("a.cf32");
    std::fs::write(os::to_path(&p), []).unwrap();
    let f = IqFile::open(&p).unwrap();
    let mut s = [[1f32; 2]; 2];
    f.read(&FormatParams::default(), 0, &mut s);
    assert_eq!((f.num_samples(&FormatParams::default()), s), (0, [[0.0; 2]; 2]), "an empty file");
    assert!(IqFile::open(&d.at("none")).err().unwrap().ends_with("No such file or directory") || cfg!(windows));
    assert!(IqFile::open(&d.at("")).is_err(), "a folder");

    let mut b = Vec::new();
    encode(SampleFormat::Cf32, &[[0.5, 0.25]; 8], &mut b);
    std::fs::write(os::to_path(&p), &b).unwrap();
    let f = IqFile::open(&p).unwrap();
    // A negative header gives no samples (issue #39).
    let fp = FormatParams { header_bytes: -65536, ..FormatParams::default() };
    f.read(&fp, 0, &mut s);
    assert_eq!((f.num_samples(&fp), s), (0, [[0.0; 2]; 2]));
    let mut s = [[9f32; 2]; 10];
    f.read(&FormatParams::default(), -1, &mut s);
    assert_eq!((s[0], s[1], s[8], s[9]), ([0.0; 2], [0.5, 0.25], [0.5, 0.25], [0.0; 2]));
    f.read(&FormatParams::default(), i64::MAX, &mut s);
    assert_eq!(s, [[0.0; 2]; 10]);
}

/// segment_check: a file that gets shorter while it is open (issue #41).
#[cfg(unix)]
#[test]
fn truncated_while_open() {
    let d = Dir::new();
    let p = d.at("trunc.cf32");
    let n = 64 * 1024;
    let mut b = Vec::new();
    encode(SampleFormat::Cf32, &vec![[0.5, -0.25]; n as usize], &mut b);
    std::fs::write(os::to_path(&p), &b).unwrap();
    let other = IqFile::open(&p).unwrap();
    let f = IqFile::open(&p).unwrap();
    let fp = FormatParams::default();
    let mut out = [[0f32; 2]; 1024];
    f.read(&fp, 0, &mut out);
    assert!(!f.truncated() && out[5] == [0.5, -0.25]);
    std::fs::OpenOptions::new().write(true).open(os::to_path(&p)).unwrap().set_len(16 * 1024).unwrap();
    f.read(&fp, n - 1024, &mut out);
    assert_eq!(out, [[0.0; 2]; 1024], "a read past the new end gives zeros (no SIGBUS)");
    assert!(f.data()[300 * 1024..][..4096].iter().all(|&b| b == 0));
    f.read(&fp, 100, &mut out[..4]);
    assert_eq!(out[0], [0.5, -0.25], "the part before the new end still reads");
    assert!(f.truncated());
    assert!(!other.truncated(), "each mapping has its own flag");
}

#[test]
fn sigmf_annotations() {
    let d = Dir::new();
    let meta = d.at("a.sigmf-meta");
    assert_eq!(meta_path(&d.at("a.sigmf-data")).unwrap(), meta);
    assert_eq!(meta_path(b"a.cf32"), None);
    std::fs::write(
        os::to_path(&meta),
        b"{\"global\": {\"core:datatype\": \"ci16_le\", \"x:y\": \"caf\xe9\"}, \"captures\": [], \"annotations\": [\
          {\"core:sample_start\": 50, \"core:generator\": \"wvt\"}, {\"core:sample_start\": 70, \"core:label\": \"mine\"}]}",
    )
    .unwrap();
    let new = |start, band| SigmfAnnotation { start, count: Some(10), band, label: "sig".into(), ..Default::default() };
    let add = [new(90, Some((1e6, 2e6))), new(10, None)];
    assert_eq!(replace_annotations(&meta, b"wvt", &add).unwrap(), 1);
    let text = read(&meta);
    assert!(text.contains_str("    \"x:y\": \"caf\u{fffd}\"\n".replace('\u{fffd}', "").trim_end_matches("\"\n")));
    assert!(text.windows(5).any(|w| w == b"caf\xe9\""), "bytes that are not UTF-8 stay");
    let g = guess_meta(&meta);
    let got: Vec<_> = g.annotations.iter().map(|a| (a.start, a.count, a.band, a.label.to_string())).collect();
    let row = |s, n, b, l: &str| (s, n, b, l.to_string());
    assert_eq!(
        got,
        [row(10, Some(10), None, "sig"), row(70, None, None, "mine"), row(90, Some(10), Some((1e6, 2e6)), "sig")]
    );
    assert_eq!(replace_annotations(&meta, b"wvt", &[]).unwrap(), 2);

    std::fs::write(os::to_path(&meta), "[1]").unwrap();
    assert!(replace_annotations(&meta, b"wvt", &add).unwrap_err().contains("not a SigMF metadata object"));
    assert_eq!(read(&meta), b"[1]", "the file does not change");
}

fn ramp(from: i64, n: i64) -> Vec<u8> {
    (from..from + n).flat_map(|i| [(i & 0x7fff) as i16, 0]).flat_map(i16::to_ne_bytes).collect()
}
fn source() -> RecordSource {
    RecordSource { fmt: SampleFormat::Ci16, rate: 10_000.0, fc: 1e6, ..Default::default() }
}
fn exact(p: BString) -> RecordConfig {
    RecordConfig { name: OutputName::Exact(p), ..Default::default() }
}

/// live_check: the recording starts at the position that was asked for.
#[test]
fn record_from_before_now() {
    let d = Dir::new();
    let ring = Arc::new(SampleRing::new(1 << 16, 4));
    ring.push(&ramp(0, 50_000));
    let record = |start_at, name: &str, more| {
        let mut rec = Recorder::default();
        rec.start(ring.clone(), RecordSource { start_at, ..source() }, exact(d.at(name))).unwrap();
        ring.push(&ramp(ring.written(), more));
        rec.stop();
        let st = rec.status();
        assert!(!st.failed && !st.active, "{}", st.stop_reason);
        let b = read(&st.data_path);
        assert_eq!((b.len() as i64, st.bytes), (st.samples * 4, b.len() as u64));
        (st.samples, b.first_chunk::<2>().map(|&x| i16::from_le_bytes(x)))
    };
    assert_eq!(record(Some(40_000), "before", 100), (10_100, Some((40_000 & 0x7fff) as i16)));
    assert_eq!(record(None, "now", 50), (50, Some((50_100 & 0x7fff) as i16)));
    assert_eq!(record(Some(0), "old", 0).0, ring.capacity() / 2);
    assert_eq!(record(Some(1_000_000), "future", 10).0, 10);
    // A start that fails leaves the ring open for the producer.
    let mut rec = Recorder::default();
    assert!(rec.start(ring.clone(), source(), exact(d.at("before"))).is_err(), "a name that exists");
    let w = ring.written();
    (0..10).for_each(|_| ring.push(&ramp(0, 20_000)));
    assert_eq!((ring.written(), ring.dropped_gate()), (w + 200_000, 0));
}

#[test]
fn sigmf_metadata() {
    let d = Dir::new();
    let ring = Arc::new(SampleRing::new(1 << 16, 4));
    let mut rec = Recorder::default();
    ring.note_gap(Some(3), "before the recording");
    let cfg = RecordConfig {
        description: "a \"test\"".into(),
        extra_global: "\"x:y\": 1".into(),
        start_time: StartTime::At(1767225600.5),
        max_seconds: Some(0.1),
        ..exact(d.at("new/folder/rec"))
    };
    rec.start(ring.clone(), RecordSource { hw: "sim".into(), ..source() }, cfg).unwrap();
    ring.push(&ramp(0, 100));
    ring.note_gap(Some(7), "overflow");
    ring.push(&ramp(100, 100));
    rec.note_retune(2e6);
    rec.annotate(50, 20, "burst".into());
    ring.push(&ramp(200, 5000));
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while rec.active() && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(2));
    }
    let st = rec.status();
    assert_eq!((st.stop_reason.as_str(), st.samples, st.gaps, st.dropped), ("limit reached", 1000, 1, 7));
    let text = read(&st.meta_path);
    let v = json::parse(&text).unwrap();
    let g = v.get("global").unwrap();
    assert_eq!((g.string("core:description"), g.number("x:y", 0.0)), ("a \"test\"".into(), 1.0));
    let caps = v.get("captures").unwrap().as_array().unwrap();
    assert_eq!(caps[0].string("core:datetime"), "2026-01-01T00:00:00.500Z");
    assert_eq!((caps[1].number("core:sample_start", 0.0), caps[1].number("core:frequency", 0.0)), (200.0, 2e6));
    let anns = v.get("annotations").and_then(Json::as_array).unwrap();
    assert_eq!(anns[0].string("core:label"), "burst");
    assert_eq!(anns[1].string("core:comment"), "7 samples dropped: overflow");
}

/// siggen_check: the BLUE header follows the recording, so a file cut short opens.
#[test]
fn blue_recording() {
    let d = Dir::new();
    let ring = Arc::new(SampleRing::new(1 << 16, 4));
    let src = RecordSource { rate: 1e6, fc: 433.92e6, ..source() };
    let path = d.at("live.tmp");
    let cfg = |n| RecordConfig { container: FileContainer::Blue, blue: BlueLayout::Frames(n), ..exact(d.at("live")) };
    let mut rec = Recorder::default();
    assert!(rec.start(ring.clone(), src.clone(), cfg(0)).is_err() && !exists(&path));
    rec.start(ring.clone(), src.clone(), cfg(4096)).unwrap();
    ring.push(&vec![1; 40_000]);
    std::thread::sleep(Duration::from_millis(1500));
    let h = Header::read_file(&path).unwrap();
    assert_eq!((h.data_size, h.ext_size, h.kind, h.subsize, h.ydelta), (40_000.0, 0, 2000, 4096, 4096e-6));
    rec.note_retune(915e6);
    rec.stop();
    let h = Header::read_file(&path).unwrap();
    assert!(h.data_size == 40_000.0 && h.ext_start > 0);
    assert_eq!((h.find("WVT_RETUNES").unwrap().num, h.find("RF_FREQ").unwrap().num), (1.0, 433.92e6));

    // cu8 becomes ci8.
    let ring = Arc::new(SampleRing::new(1 << 12, 2));
    let src = RecordSource { fmt: SampleFormat::Cu8, ..src };
    let cfg = RecordConfig { container: FileContainer::Blue, ..exact(d.at("cu8")) };
    rec.start(ring.clone(), src, cfg).unwrap();
    ring.push(&[0, 128, 255, 127]);
    rec.stop();
    let b = read(&d.at("cu8.tmp"));
    assert_eq!((&b[52..54], &b[512..516]), (&b"CB"[..], &[0x80u8, 0, 0x7f, 0xff][..]));
}

/// siggen_check: an existing .sigmf-meta is never replaced (issue #47).
#[test]
fn keeps_existing_metadata() {
    let d = Dir::new();
    let ring = || Arc::new(SampleRing::new(1 << 16, 4));
    let old = d.at("excl.sigmf-meta");
    std::fs::write(os::to_path(&old), r#"{"old": true}"#).unwrap();
    let mut rec = Recorder::default();
    let e = rec.start(ring(), source(), exact(d.at("excl"))).unwrap_err();
    assert!(e.contains(".sigmf-meta"), "{e}");
    assert!(read(&old) == br#"{"old": true}"# && !exists(&d.at("excl.sigmf-data")));
    std::fs::remove_file(os::to_path(&old)).unwrap();
    rec.start(ring(), source(), exact(d.at("excl"))).unwrap();
    rec.stop();
    assert!(read(&old).len() > 20 && exists(&d.at("excl.sigmf-data")));
}

#[test]
fn raw_recording_names() {
    let d = Dir::new();
    let cfg =
        RecordConfig { name: OutputName::Prefix(d.at("cap")), container: FileContainer::Raw, ..Default::default() };
    let mut rec = Recorder::default();
    let src = RecordSource { rate: 2.4e6, fc: 433.92e6, ..source() };
    rec.start(Arc::new(SampleRing::new(4096, 4)), src, cfg).unwrap();
    rec.stop();
    let st = rec.status();
    assert!(st.data_path.ends_with(b"_433.920MHz_2.4MSps.cs16") && st.meta_path.is_empty(), "{}", st.data_path);
    let g = guess_meta(&st.data_path);
    assert_eq!((g.rate, g.fc, g.format), (Some(2.4e6), Some(433.92e6), Some((SampleFormat::Ci16, false))));
}
