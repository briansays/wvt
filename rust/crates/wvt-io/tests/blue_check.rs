//! The port of tools/blue_check.cpp: the header at its fixed byte offsets, the
//! keywords, and BLUE files of either byte order through guess_meta and
//! IqFile. The files are built byte by byte here, not with Header::serialize,
//! so a mistake in both the writer and the reader cannot hide.
use bstr::BString;
use wvt_common::os;
use wvt_io::bluefile::{self as blue, Header, Keyword};
use wvt_io::format::{Cf32, FormatParams, SampleFormat};
use wvt_io::iq_file::IqFile;
use wvt_io::meta::{guess_meta, FileMeta};

struct Bytes {
    b: Vec<u8>,
    be: bool,
}

macro_rules! numbers {
    ($($name:ident: $t:ty),*) => { $(
        fn $name(&mut self, at: usize, v: $t) {
            let x = if self.be { v.to_be_bytes() } else { v.to_le_bytes() };
            self.text(at, &x);
        }
    )* };
}

impl Bytes {
    fn new(n: usize, be: bool) -> Self {
        Bytes { b: vec![0; n], be }
    }
    fn text(&mut self, at: usize, s: &[u8]) {
        if self.b.len() < at + s.len() {
            self.b.resize(at + s.len(), 0);
        }
        self.b[at..at + s.len()].copy_from_slice(s);
    }
    numbers!(i16: i16, i32: i32, f32: f32, f64: f64);
    fn end(&self) -> usize {
        self.b.len()
    }
    /// Little-endian (or `be`) sample parts, appended.
    fn add_i16(&mut self, v: i16) {
        self.i16(self.end(), v);
    }
    fn add_f32(&mut self, v: f32) {
        self.f32(self.end(), v);
    }
    fn keyword(&mut self, tag: &str, kind: u8, value: &[u8]) {
        let at = self.end();
        let lkey = (8 + value.len() + tag.len()).next_multiple_of(8);
        self.i32(at, lkey as i32);
        self.i16(at + 4, (lkey - value.len()) as i16);
        self.text(at + 6, &[tag.len() as u8, kind]);
        self.text(at + 8, value);
        self.text(at + 8 + value.len(), tag.as_bytes());
        self.b.resize(at + lkey, 0);
    }
    /// Appends an extended header at the next 512-byte block and points the header at it.
    fn attach(&mut self, ext: &Bytes) {
        self.b.resize(self.end().next_multiple_of(512), 0);
        self.i32(24, (self.end() / 512) as i32);
        self.i32(28, ext.end() as i32);
        self.b.extend_from_slice(&ext.b);
    }
}

/// A header control block, the way X-Midas lays it out.
fn hcb(be: bool, format: &str, data_size: f64, kind: i32, xdelta: f64) -> Bytes {
    let mut h = Bytes::new(512, be);
    let rep: &[u8] = if be { b"IEEE" } else { b"EEEI" };
    h.text(0, b"BLUE");
    h.text(4, rep);
    h.text(8, rep);
    h.f64(32, 512.0);
    h.f64(40, data_size);
    h.i32(48, kind);
    h.text(52, format.as_bytes());
    h.f64(264, xdelta);
    h.i32(272, 1);
    h
}

fn framed(format: &str, data_size: f64, subsize: i32, ydelta: f64) -> Bytes {
    let mut h = hcb(false, format, data_size, 2000, 1e-6);
    h.i32(276, subsize);
    h.f64(288, ydelta);
    h.i32(296, 1);
    h
}

struct Dir(tempfile::TempDir);
impl Dir {
    fn new() -> Self {
        Dir(tempfile::tempdir().unwrap())
    }
    fn write(&self, name: &str, b: &[u8]) -> BString {
        let p = os::join(os::from_path(self.0.path()), name);
        std::fs::write(os::to_path(&p), b).unwrap();
        p
    }
}

fn open(path: &[u8], g: &FileMeta) -> (IqFile, FormatParams) {
    let mut fp = FormatParams::default();
    g.apply(&mut fp);
    (IqFile::open(path).unwrap(), fp)
}

fn sample(f: &IqFile, fp: &FormatParams, at: i64) -> Cf32 {
    let mut s = [[9f32; 2]];
    f.read(fp, at, &mut s);
    s[0]
}

#[test]
fn header_and_keyword_layout() {
    let h = Header {
        data_size: 4096.0,
        format: *b"CI",
        timecode: 2.5e9,
        xdelta: 1.0 / 2.4e6,
        main_keywords: vec![Keyword::text("IO", "wvt")],
        ..Header::default()
    };
    let mut want = hcb(false, "CI", 4096.0, 1000, 1.0 / 2.4e6);
    want.f64(56, 2.5e9);
    want.i32(160, 7);
    want.text(164, b"IO=wvt\0");
    assert_eq!(h.serialize()[..], want.b);
    let back = Header::parse(&want.b).unwrap();
    assert_eq!(back, h);
    assert_eq!(back.find("io").unwrap().text, "wvt");
    assert_eq!(back.find("IO").unwrap().as_number(), None);

    let f2 = Header { kind: 2000, xdelta: 1e-6, subsize: 256, ydelta: 256e-6, ..Header::default() };
    let want = framed("CF", 0.0, 256, 256e-6);
    assert_eq!(f2.serialize()[..], want.b);
    assert_eq!(Header::parse(&want.b).unwrap(), f2);

    let keys = [Keyword::number("RF_FREQ", 915e6), Keyword::text("HW", "rtl")];
    let k = blue::serialize_keywords(&keys);
    let mut want = Bytes::new(0, false);
    want.keyword("RF_FREQ", b'D', &915e6f64.to_le_bytes());
    want.keyword("HW", b'A', b"rtl");
    assert_eq!(k, want.b);
    assert_eq!((k.len(), k[0], k[4], k[6], k[7]), (24 + 16, 24, 16, 7, b'D'));
    let mut back = Vec::new();
    blue::parse_keywords(&k, false, &mut back).unwrap();
    assert_eq!(back, keys);

    for f in SampleFormat::ALL {
        let code = blue::format_code(f);
        assert_eq!(code.is_none(), f == SampleFormat::Cu8);
        assert!(code.is_none_or(|c| blue::sample_format(c) == Some(f)));
    }
    assert_eq!(blue::sample_format(*b"SF"), None);
}

#[test]
fn little_endian_cf32() {
    let d = Dir::new();
    let n = 1000;
    let at = |i: i64| [(0.01 * i as f64).cos() as f32, (0.01 * i as f64).sin() as f32];
    let mut file = hcb(false, "CF", n as f64 * 8.0, 1000, 1.0 / 2e6);
    file.f64(56, 1767225600.0 - blue::EPOCH_1950);
    (0..n).flat_map(at).for_each(|v| file.add_f32(v));
    let mut ext = Bytes::new(0, false);
    ext.keyword("COL_RF", b'D', &433.92e6f64.to_le_bytes());
    ext.keyword("TC_PREC", b'A', b"0.25");
    file.attach(&ext);
    let path = d.write("le_cf32.dat", &file.b);
    let g = guess_meta(&path);
    assert_eq!((g.source.as_str(), g.format, g.header_bytes), ("BLUE header", Some((SampleFormat::Cf32, false)), 512));
    assert!((g.rate.unwrap() - 2e6).abs() < 1e-6);
    assert_eq!(g.fc, Some(433.92e6));
    assert!((g.start_time - 1767225600.25).abs() < 1e-6);
    g.readable().unwrap();
    let (f, fp) = open(&path, &g);
    assert_eq!(f.num_samples(&fp), n, "the extended header is not samples");
    assert_eq!((sample(&f, &fp, 0), sample(&f, &fp, n - 1), sample(&f, &fp, n)), (at(0), at(n - 1), [0.0; 2]));
}

#[test]
fn big_endian_ci16() {
    let d = Dir::new();
    let mut file = hcb(true, "CI", 500.0 * 4.0, 1001, 1e-6);
    for i in 0..500 {
        file.add_i16(i * 10);
        file.add_i16(-i * 10);
    }
    let mut ext = Bytes::new(0, true);
    ext.keyword("RF_FREQ", b'L', &100_000_000i32.to_be_bytes());
    file.attach(&ext);
    let path = d.write("be_ci16.tmp", &file.b);
    let g = guess_meta(&path);
    assert_eq!(g.format, Some((SampleFormat::Ci16, true)));
    assert_eq!((g.rate, g.fc, g.start_time), (Some(1e6), Some(100e6), 0.0));
    let (f, fp) = open(&path, &g);
    assert_eq!(f.num_samples(&fp), 500);
    assert_eq!(sample(&f, &fp, 7), [70.0 / 32768.0, -70.0 / 32768.0]);
}

#[test]
fn where_the_samples_end() {
    let d = Dir::new();
    // data_size 0 and no extended header (a writer that stopped early): the file end.
    let mut file = hcb(false, "CB", 0.0, 1000, 1e-6);
    file.b.resize(512 + 300, 1);
    let path = d.write("unfinished.tmp", &file.b);
    let g = guess_meta(&path);
    let (f, fp) = open(&path, &g);
    assert_eq!((fp.fmt, f.num_samples(&fp)), (SampleFormat::Ci8, 150));
    // Padding after the data.
    let mut file = hcb(false, "CF", 80.0, 1000, 1e-6);
    file.b.resize(512 + 1024, 0);
    let path = d.write("padded.tmp", &file.b);
    let (f, fp) = open(&path, &guess_meta(&path));
    assert_eq!(f.num_samples(&fp), 10);
    let by_hand = FormatParams { header_bytes: 512, ..FormatParams::default() };
    assert_eq!(f.num_samples(&by_hand), 10);
}

#[test]
fn frames_of_time_samples() {
    let d = Dir::new();
    let mut file = framed("CI", 500.0 * 4.0, 100, 100.0 * 1e-6);
    for i in 0..500 {
        file.add_i16(i);
        file.add_i16(0);
    }
    let mut ext = Bytes::new(0, false);
    ext.keyword("RF_FREQ", b'D', &1e9f64.to_le_bytes());
    file.attach(&ext);
    let path = d.write("framed.tmp", &file.b);
    let g = guess_meta(&path);
    g.readable().unwrap();
    assert_eq!((g.format, g.rate, g.fc), (Some((SampleFormat::Ci16, false)), Some(1e6), Some(1e9)));
    assert_eq!(g.source, "BLUE header (type 2000, 100-sample frames)");
    let (f, fp) = open(&path, &g);
    assert_eq!(f.num_samples(&fp), 500);
    assert_eq!(sample(&f, &fp, 250)[0], 250.0 / 32768.0);

    for (ydelta, word) in [(150e-6, "gaps"), (50e-6, "overlaps")] {
        let mut file = framed("CF", 800.0, 100, ydelta);
        file.b.resize(512 + 800, 0);
        let g = guess_meta(&d.write("framed_gaps.tmp", &file.b));
        assert!(g.readable().is_ok() && g.source.contains(word), "{}", g.source);
    }
}

#[test]
fn frequency_in_the_header_field() {
    let kw = b"RF_FREQ=2.4e9\0X=1\0";
    let mut file = hcb(false, "CF", 16.0, 1000, 1e-6);
    file.i32(160, kw.len() as i32);
    file.text(164, kw);
    file.b.resize(512 + 16, 0);
    let d = Dir::new();
    assert_eq!(guess_meta(&d.write("mainkw.tmp", &file.b)).fc, Some(2.4e9));
}

#[test]
fn refused() {
    let d = Dir::new();
    let check = |mut file: Bytes, needle: &str| {
        file.b.resize(512 + 64, 0);
        let e = guess_meta(&d.write("refused.tmp", &file.b)).readable().unwrap_err();
        assert!(e.contains(needle), "{e}");
    };
    check(hcb(false, "CF", 64.0, 3000, 1e-6), "type 3000");
    let mut s = framed("CF", 64.0, 8, 8e-6);
    s.i32(272, 3); // Hz: each frame is a spectrum
    check(s, "frequency (spectra)");
    check(framed("CF", 64.0, 0, 0.0), "subsize 0");
    check(hcb(false, "SF", 64.0, 1000, 1e-6), "format 'SF'");
    let mut s = hcb(false, "CF", 64.0, 1000, 1e-6);
    s.i32(12, 1);
    check(s, "detached");
    let mut s = hcb(false, "CF", 64.0, 1000, 1e-6);
    s.text(4, b"VAXD");
    check(s, "head_rep");
    let g = guess_meta(&d.write("short.cf32", b"BLUE but short"));
    assert!(g.readable().is_ok() && g.source == "file extension");
}

#[test]
fn damaged_extended_headers() {
    let mut x = 133u64;
    let mut rng = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 24) as usize
    };
    for t in 0..20_000 {
        let mut b: Vec<u8> = (0..rng() % 200).map(|_| rng() as u8).collect();
        if b.len() >= 8 && t % 2 == 1 {
            b[..4].copy_from_slice(&(8 * (1 + rng() as i32 % 8)).to_le_bytes());
            // a plausible first lkey
        }
        let _ = blue::parse_keywords(&b, t % 3 == 0, &mut Vec::new());
    }
}

#[test]
fn a_size_that_is_too_large() {
    // As in a damaged file: the data ends with the file.
    for (data_start, data_size) in [(512.0, 1e21), (512.0, f64::INFINITY), (1e300, 1e300)] {
        let h = Header { data_start, data_size, ..Default::default() };
        assert_eq!(h.data_end(4096), 4096);
    }
}
