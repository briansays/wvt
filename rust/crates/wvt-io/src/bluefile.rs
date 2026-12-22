//! BLUE files (X-Midas, NeXtMidas, REDHAWK; issue #133): a 512-byte header
//! control block, the samples, and an optional extended header of typed
//! keywords, usually after the samples. wvt reads complex samples from type
//! 1000 files (one dimension) and from type 2000 files whose frames hold time
//! samples, and writes both.
use crate::format::SampleFormat;
use bstr::{BStr, BString, ByteSlice};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use wvt_common::num::{is_space, strtod};
use wvt_common::{log_warn, os};

pub const HEADER_BYTES: usize = 512;
/// 1950-01-01 00:00 UTC in seconds since 1970.
pub const EPOCH_1950: f64 = -631152000.0;
/// Larger extended headers are not read.
pub const MAX_EXT_BYTES: usize = 16 << 20;

/// Values of `xunits` and `yunits`.
pub const UNITS_NONE: i32 = 0;
pub const UNITS_TIME: i32 = 1;
pub const UNITS_HZ: i32 = 3;

/// Byte offsets in the header control block.
mod at {
    pub const HEAD_REP: usize = 4;
    pub const DATA_REP: usize = 8;
    pub const DETACHED: usize = 12;
    pub const EXT_START: usize = 24;
    pub const EXT_SIZE: usize = 28;
    pub const DATA_START: usize = 32;
    pub const DATA_SIZE: usize = 40;
    pub const TYPE: usize = 48;
    pub const FORMAT: usize = 52;
    pub const TIMECODE: usize = 56;
    pub const KEY_LENGTH: usize = 160;
    pub const KEYWORDS: usize = 164;
    pub const KEYWORDS_MAX: usize = 92;
    pub const XSTART: usize = 256;
    pub const XDELTA: usize = 264;
    pub const XUNITS: usize = 272;
    pub const SUBSIZE: usize = 276;
    pub const YSTART: usize = 280;
    pub const YDELTA: usize = 288;
    pub const YUNITS: usize = 296;
}

/// A keyword of the extended header, or of the header's own keyword field.
#[derive(Debug, Clone, PartialEq)]
pub struct Keyword {
    pub tag: BString,
    /// 'A' text; 'B' i8, 'I' i16, 'L' i32, 'X' i64, 'F' f32, 'D' f64, 'O' u8
    pub kind: u8,
    /// Kind 'A'
    pub text: BString,
    /// The numeric kinds: the first value.
    pub num: f64,
}

impl Keyword {
    pub fn text(tag: impl Into<BString>, text: impl Into<BString>) -> Self {
        Keyword { tag: tag.into(), kind: b'A', text: text.into(), num: 0.0 }
    }
    pub fn number(tag: impl Into<BString>, num: f64) -> Self {
        Keyword { tag: tag.into(), kind: b'D', text: BString::default(), num }
    }
    /// The value as a finite number: `num`, or the text read as one.
    pub fn as_number(&self) -> Option<f64> {
        if self.kind != b'A' {
            return Some(self.num).filter(|v| v.is_finite());
        }
        let (v, end) = strtod(&self.text)?;
        // As in C, the text ends at a NUL.
        let rest = self.text[end..].iter().take_while(|&&c| c != 0);
        (rest.copied().all(is_space) && v.is_finite()).then_some(v)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Header {
    /// head_rep "IEEE"
    pub head_big_endian: bool,
    /// data_rep "IEEE"
    pub data_big_endian: bool,
    pub detached: i32,
    /// The extended header's position in 512-byte blocks (0 = none).
    pub ext_start: i32,
    pub ext_size: i32,
    pub data_start: f64,
    pub data_size: f64,
    pub kind: i32,
    pub format: [u8; 2],
    /// Seconds since 1950-01-01 UTC; 0 = unknown.
    pub timecode: f64,
    pub xstart: f64,
    pub xdelta: f64,
    pub xunits: i32,
    /// Type 2000 only, as are the next three: samples in a frame.
    pub subsize: i32,
    pub ystart: f64,
    pub ydelta: f64,
    pub yunits: i32,
    /// "TAG=value" pairs from the header's 92-byte field.
    pub main_keywords: Vec<Keyword>,
    /// The extended header.
    pub keywords: Vec<Keyword>,
}

impl Default for Header {
    fn default() -> Self {
        Header {
            head_big_endian: false,
            data_big_endian: false,
            detached: 0,
            ext_start: 0,
            ext_size: 0,
            data_start: HEADER_BYTES as f64,
            data_size: 0.0,
            kind: 1000,
            format: *b"CF",
            timecode: 0.0,
            xstart: 0.0,
            xdelta: 0.0,
            xunits: UNITS_TIME,
            subsize: 0,
            ystart: 0.0,
            ydelta: 0.0,
            yunits: UNITS_TIME,
            main_keywords: Vec::new(),
            keywords: Vec::new(),
        }
    }
}

/// Reads numbers at byte offsets. The caller has checked the length.
struct Fields<'a> {
    b: &'a [u8],
    big_endian: bool,
}

macro_rules! field {
    ($($name:ident: $t:ty),*) => { $(
        fn $name(&self, at: usize) -> $t {
            let mut b = [0; size_of::<$t>()];
            b.copy_from_slice(&self.b[at..at + size_of::<$t>()]);
            if self.big_endian { <$t>::from_be_bytes(b) } else { <$t>::from_le_bytes(b) }
        }
    )* };
}

impl Fields<'_> {
    field!(i16: i16, i32: i32, i64: i64, f32: f32, f64: f64);
}

impl Header {
    pub fn framed(&self) -> bool {
        self.kind / 1000 == 2
    }

    /// The first keyword with this tag (case ignored), the extended header first.
    pub fn find(&self, tag: &str) -> Option<&Keyword> {
        self.keywords.iter().chain(&self.main_keywords).find(|k| k.tag.eq_ignore_ascii_case(tag.as_bytes()))
    }

    /// Parses the 512-byte header (without the extended header).
    pub fn parse(p: &[u8]) -> Result<Header, String> {
        if p.len() < HEADER_BYTES || !p.starts_with(b"BLUE") {
            return Err("not a BLUE file".into());
        }
        let rep = |at: usize, name: &str| match &p[at..at + 4] {
            b"EEEI" => Ok(false),
            b"IEEE" => Ok(true),
            other => Err(format!("BLUE header: unknown {name} '{}'", BStr::new(other))),
        };
        let mut h = Header {
            head_big_endian: rep(at::HEAD_REP, "head_rep")?,
            data_big_endian: rep(at::DATA_REP, "data_rep")?,
            ..Header::default()
        };
        let f = Fields { b: p, big_endian: h.head_big_endian };
        h.detached = f.i32(at::DETACHED);
        h.ext_start = f.i32(at::EXT_START);
        h.ext_size = f.i32(at::EXT_SIZE);
        h.data_start = f.f64(at::DATA_START);
        h.data_size = f.f64(at::DATA_SIZE);
        h.kind = f.i32(at::TYPE);
        h.format = [p[at::FORMAT], p[at::FORMAT + 1]];
        h.timecode = f.f64(at::TIMECODE);
        h.xstart = f.f64(at::XSTART);
        h.xdelta = f.f64(at::XDELTA);
        h.xunits = f.i32(at::XUNITS);
        if h.framed() {
            h.subsize = f.i32(at::SUBSIZE);
            h.ystart = f.f64(at::YSTART);
            h.ydelta = f.f64(at::YDELTA);
            h.yunits = f.i32(at::YUNITS);
        }
        let size_ok = |v: f64| (0.0..=1e18).contains(&v); // not NaN
        if !size_ok(h.data_start) || !size_ok(h.data_size) {
            return Err("BLUE header: bad data_start or data_size".into());
        }
        if h.ext_start < 0 || h.ext_size < 0 {
            (h.ext_start, h.ext_size) = (0, 0);
        }
        if !h.timecode.is_finite() {
            h.timecode = 0.0;
        }
        let len = f.i32(at::KEY_LENGTH).clamp(0, at::KEYWORDS_MAX as i32) as usize;
        for kv in p[at::KEYWORDS..at::KEYWORDS + len].split(|&c| c == 0) {
            if let Some(eq) = kv.find_byte(b'=').filter(|&eq| eq > 0) {
                h.main_keywords.push(Keyword::text(&kv[..eq], &kv[eq + 1..]));
            }
        }
        Ok(h)
    }

    /// Reads the header and the extended header of a file. A bad extended
    /// header is only a warning in the log.
    pub fn read_file(path: &[u8]) -> Result<Header, String> {
        let mut f = File::open(os::to_path(path)).map_err(|_| format!("cannot open '{}'", BStr::new(path)))?;
        let mut b = Vec::with_capacity(HEADER_BYTES);
        // A read error leaves the block short: not a BLUE file.
        let _ = Read::by_ref(&mut f).take(HEADER_BYTES as u64).read_to_end(&mut b);
        let mut h = Header::parse(&b)?;
        if h.ext_start > 0 && h.ext_size > 0 {
            if let Err(e) = h.read_ext(&mut f) {
                log_warn!("file", "{}: BLUE {e}; its keywords were not all read", BStr::new(path));
            }
        }
        Ok(h)
    }

    fn read_ext(&mut self, f: &mut File) -> Result<(), String> {
        if self.ext_size as usize > MAX_EXT_BYTES {
            return Err(format!("extended header of {} bytes is too large", self.ext_size));
        }
        let mut ext = vec![0; self.ext_size as usize];
        f.seek(SeekFrom::Start(self.ext_start as u64 * HEADER_BYTES as u64))
            .and_then(|_| f.read_exact(&mut ext))
            .map_err(|_| "extended header is past the end of the file")?;
        parse_keywords(&ext, self.head_big_endian, &mut self.keywords)
    }

    /// The byte where the samples end: data_start + data_size, but not past
    /// the extended header or the file. data_size 0 (a header that was never
    /// updated) means up to the extended header or the file end.
    pub fn data_end(&self, file_size: u64) -> u64 {
        let mut end = file_size;
        if self.ext_start > 0 && self.ext_size > 0 {
            end = end.min(self.ext_start as u64 * HEADER_BYTES as u64);
        }
        if self.data_size > 0.0 {
            end = end.min((self.data_start as u64).saturating_add(self.data_size as u64));
        }
        end
    }

    /// The little-endian header with the main keywords that fit.
    pub fn serialize(&self) -> [u8; HEADER_BYTES] {
        let mut b = [0; HEADER_BYTES];
        let mut put = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
        put(0, b"BLUE");
        put(at::HEAD_REP, b"EEEI");
        put(at::DATA_REP, b"EEEI");
        put(at::DETACHED, &self.detached.to_le_bytes());
        put(at::EXT_START, &self.ext_start.to_le_bytes());
        put(at::EXT_SIZE, &self.ext_size.to_le_bytes());
        put(at::DATA_START, &self.data_start.to_le_bytes());
        put(at::DATA_SIZE, &self.data_size.to_le_bytes());
        put(at::TYPE, &self.kind.to_le_bytes());
        put(at::FORMAT, &self.format);
        put(at::TIMECODE, &self.timecode.to_le_bytes());
        let mut keys = Vec::new();
        for k in &self.main_keywords {
            let mut kv = [&k.tag[..], b"="].concat();
            if k.kind == b'A' {
                kv.extend_from_slice(&k.text);
            } else {
                kv.extend_from_slice(format!("{:.6}", k.num).as_bytes());
            }
            kv.push(0);
            if keys.len() + kv.len() > at::KEYWORDS_MAX {
                break;
            }
            keys.extend_from_slice(&kv);
        }
        put(at::KEY_LENGTH, &(keys.len() as i32).to_le_bytes());
        put(at::KEYWORDS, &keys);
        put(at::XSTART, &self.xstart.to_le_bytes());
        put(at::XDELTA, &self.xdelta.to_le_bytes());
        put(at::XUNITS, &self.xunits.to_le_bytes());
        if self.framed() {
            put(at::SUBSIZE, &self.subsize.to_le_bytes());
            put(at::YSTART, &self.ystart.to_le_bytes());
            put(at::YDELTA, &self.ydelta.to_le_bytes());
            put(at::YUNITS, &self.yunits.to_le_bytes());
        }
        b
    }
}

/// Appends the keywords of an extended header to `out`. On an error, the ones
/// before the damaged record stay in `out`.
pub fn parse_keywords(p: &[u8], big_endian: bool, out: &mut Vec<Keyword>) -> Result<(), String> {
    // Each record: lkey i32 (record bytes, a multiple of 8), lext i16 (record
    // bytes that are not the value), ltag i8, type char, value, tag, padding.
    let mut i = 0;
    while i + 8 <= p.len() {
        let r = Fields { b: &p[i..], big_endian };
        let (lkey, lext) = (i64::from(r.i32(0)), i64::from(r.i16(4)));
        let ltag = i64::from(r.b[6] as i8);
        let kind = r.b[7];
        if lkey == 0 {
            break; // zero padding after the last record
        }
        let bad = lkey < 8 || lkey > r.b.len() as i64 || lext < 8 || lext > lkey || ltag < 0;
        if bad || 8 + (lkey - lext) + ltag > lkey {
            return Err(format!("BLUE extended header: bad keyword record at byte {i}"));
        }
        let ldata = (lkey - lext) as usize;
        let v = Fields { b: &r.b[8..8 + ldata], big_endian };
        let tag = BString::from(&r.b[8 + ldata..8 + ldata + ltag as usize]);
        let num = match kind {
            b'B' if ldata >= 1 => Some(f64::from(v.b[0] as i8)),
            b'O' if ldata >= 1 => Some(f64::from(v.b[0])),
            b'I' if ldata >= 2 => Some(f64::from(v.i16(0))),
            b'L' if ldata >= 4 => Some(f64::from(v.i32(0))),
            b'X' if ldata >= 8 => Some(v.i64(0) as f64),
            b'F' if ldata >= 4 => Some(f64::from(v.f32(0))),
            b'D' if ldata >= 8 => Some(v.f64(0)),
            _ => None, // other types are skipped
        };
        if kind == b'A' {
            out.push(Keyword::text(tag, v.b.trim_end_with(|c| c == '\0')));
        } else if let Some(num) = num {
            out.push(Keyword { tag, kind, text: BString::default(), num });
        }
        i += lkey as usize;
    }
    Ok(())
}

/// The little-endian extended header; each record is padded to 8 bytes.
pub fn serialize_keywords(keys: &[Keyword]) -> Vec<u8> {
    let mut out = Vec::new();
    for k in keys {
        let num = k.num.to_le_bytes();
        let (kind, value) = if k.kind == b'A' { (b'A', &k.text[..]) } else { (b'D', &num[..]) };
        let tag = &k.tag[..k.tag.len().min(127)];
        let lkey = (8 + value.len() + tag.len()).next_multiple_of(8);
        let Ok(lext) = i16::try_from(lkey - value.len()) else { continue };
        let end = out.len() + lkey;
        out.extend_from_slice(&(lkey as i32).to_le_bytes());
        out.extend_from_slice(&lext.to_le_bytes());
        out.extend_from_slice(&[tag.len() as u8, kind]);
        out.extend_from_slice(value);
        out.extend_from_slice(tag);
        out.resize(end, 0);
    }
    out
}

/// The format code ("CF", "CI", ...). `None` for cu8, which BLUE does not have.
pub fn format_code(f: SampleFormat) -> Option<[u8; 2]> {
    Some(match f {
        SampleFormat::Ci8 => *b"CB",
        SampleFormat::Ci16 => *b"CI",
        SampleFormat::Ci32 => *b"CL",
        SampleFormat::Cf32 => *b"CF",
        SampleFormat::Cf64 => *b"CD",
        SampleFormat::Cu8 => return None,
    })
}

/// The sample format of a complex format code.
pub fn sample_format(code: [u8; 2]) -> Option<SampleFormat> {
    SampleFormat::ALL.into_iter().find(|&f| format_code(f) == Some(code))
}
