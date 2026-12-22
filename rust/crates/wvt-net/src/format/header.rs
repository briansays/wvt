//! Messages with a header of a fixed size: fields at fixed offsets, then the samples.
use wvt_common::num::{fmt_f, fmt_g};
use wvt_io::format::SampleFormat;

use super::samples::{ring_format, SampleLayout};
use super::{Decoded, Fixed};
use crate::wire::{check_values, Header, Info, Kind, Message};

/// The number types of a header field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Number {
    U8,
    I8,
    U16,
    I16,
    U32,
    I32,
    U64,
    I64,
    F32,
    F64,
}
impl Number {
    const NAMES: [(&'static str, Number); 10] = [
        ("u8", Number::U8),
        ("i8", Number::I8),
        ("u16", Number::U16),
        ("i16", Number::I16),
        ("u32", Number::U32),
        ("i32", Number::I32),
        ("u64", Number::U64),
        ("i64", Number::I64),
        ("f32", Number::F32),
        ("f64", Number::F64),
    ];
    /// "u32be": the type, and big endian. u8 and i8 have no byte order.
    pub fn parse(s: &str) -> Option<(Number, bool)> {
        let s = s.to_ascii_lowercase();
        let (base, big) = match s.strip_suffix("be") {
            Some(b) => (b, true),
            None => (s.strip_suffix("le").unwrap_or(&s), false),
        };
        let ty = Self::NAMES.iter().find(|n| n.0 == base)?.1;
        ((ty.bytes() == 1) == (base.len() == s.len())).then_some((ty, big))
    }
    pub fn name(self, big_endian: bool) -> String {
        let name = Self::NAMES.iter().find(|n| n.1 == self).map_or("?", |n| n.0);
        let order = match (self.bytes(), big_endian) {
            (1, _) => "",
            (_, true) => "be",
            (_, false) => "le",
        };
        format!("{name}{order}")
    }
    pub fn bytes(self) -> usize {
        match self {
            Number::U8 | Number::I8 => 1,
            Number::U16 | Number::I16 => 2,
            Number::U32 | Number::I32 | Number::F32 => 4,
            Number::U64 | Number::I64 | Number::F64 => 8,
        }
    }
    pub fn is_float(self) -> bool {
        matches!(self, Number::F32 | Number::F64)
    }
    pub fn is_signed(self) -> bool {
        matches!(self, Number::I8 | Number::I16 | Number::I32 | Number::I64)
    }
    /// The low bytes of `bits`, in the byte order.
    pub fn store(self, bits: u64, big_endian: bool, out: &mut [u8]) {
        let n = self.bytes();
        out[..n].copy_from_slice(&bits.to_le_bytes()[..n]);
        if big_endian {
            out[..n].reverse();
        }
    }
}

/// A number in the header.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeaderField {
    pub ty: Number,
    pub big_endian: bool,
    pub offset: usize,
    /// The value is multiplied by this (fc, rate, gain, time_ns only).
    pub scale: f64,
}

/// Bytes that must be at an offset, else the message is not of this format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderMatch {
    pub name: String,
    pub offset: usize,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct HeaderLayout {
    pub bytes: usize,
    pub matches: Vec<HeaderMatch>,
    pub fc: Option<HeaderField>,
    pub rate: Option<HeaderField>,
    pub gain: Option<HeaderField>,
    pub time_ns: Option<HeaderField>,
    pub index: Option<HeaderField>,
    pub seq: Option<HeaderField>,
    pub count: Option<HeaderField>,
}

/// A number that was read: as a double, and exact when it is whole and not negative.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Value {
    pub d: f64,
    pub whole: Option<u64>,
}
impl Value {
    pub fn signed(v: i64) -> Value {
        Value { d: v as f64, whole: v.try_into().ok() }
    }
    pub fn unsigned(v: u64) -> Value {
        Value { d: v as f64, whole: Some(v) }
    }
    pub fn float(d: f64) -> Value {
        Value { d, whole: None }
    }
    /// A time in ns; 0 if it is not known.
    pub fn time_ns(self, is_float: bool, scale: f64) -> u64 {
        if !is_float && scale == 1.0 {
            return self.whole.unwrap_or(0); // exact: a double has only 53 bits
        }
        let t = self.d * scale;
        if t > 0.0 && t < 1.8e19 {
            t as u64
        } else {
            0
        }
    }
}
/// A value in a message: "fc 2400000000 does not fit in u16le".
pub(super) fn does_not_fit(name: &str, v: f64, ty: &str) -> String {
    let v = if v.abs() < 1e15 && v == v.floor() { fmt_f(v, 0) } else { fmt_g(v, 9) };
    format!("{name} {v} does not fit in {ty}")
}

impl HeaderField {
    fn read(&self, p: &[u8]) -> Value {
        let n = self.ty.bytes();
        let mut b = [0; 8];
        b[..n].copy_from_slice(&p[self.offset..][..n]);
        if self.big_endian {
            b[..n].reverse();
        }
        let bits = u64::from_le_bytes(b);
        match self.ty {
            Number::F32 => Value::float(f32::from_bits(bits as u32).into()),
            Number::F64 => Value::float(f64::from_bits(bits)),
            ty if ty.is_signed() => {
                let shift = 64 - 8 * n; // sign-extend
                Value::signed((bits << shift) as i64 >> shift)
            }
            _ => Value::unsigned(bits),
        }
    }
    fn store(&self, bits: u64, header: &mut [u8]) {
        self.ty.store(bits, self.big_endian, &mut header[self.offset..]);
    }
    /// Writes `v` / the scale.
    fn write(&self, v: f64, name: &str, header: &mut [u8]) -> Result<(), String> {
        let x = v / self.scale;
        let bits = match self.ty {
            Number::F32 => (x as f32).to_bits().into(),
            Number::F64 => x.to_bits(),
            ty => {
                let r = x.round_ties_even();
                let top = 2f64.powi(8 * ty.bytes() as i32 - i32::from(ty.is_signed()));
                let low = if ty.is_signed() { -top } else { 0.0 };
                if !(r >= low && r < top) {
                    let scale = if self.scale != 1.0 { " (with the scale)" } else { "" };
                    return Err(does_not_fit(name, v, &ty.name(self.big_endian)) + scale);
                }
                if r < 0.0 {
                    r as i64 as u64
                } else {
                    r as u64
                }
            }
        };
        self.store(bits, header);
        Ok(())
    }
}

impl HeaderLayout {
    /// The fields that are set, with their names.
    pub(super) fn fields(&self) -> impl Iterator<Item = (&'static str, HeaderField)> {
        let all = [
            ("fc", self.fc),
            ("rate", self.rate),
            ("gain", self.gain),
            ("time_ns", self.time_ns),
            ("index", self.index),
            ("seq", self.seq),
            ("count", self.count),
        ];
        all.into_iter().filter_map(|(n, f)| Some((n, f?)))
    }

    pub(super) fn decode<'a>(
        &self,
        samples: &SampleLayout,
        fixed: &Fixed,
        p: &'a [u8],
        scratch: &'a mut Vec<u8>,
    ) -> Result<Decoded<'a>, String> {
        let Some(rest) = p.get(self.bytes..) else {
            return Err(format!("too short ({} bytes, the header is {})", p.len(), self.bytes));
        };
        if let Some(m) = self.matches.iter().find(|m| !p[m.offset..].starts_with(&m.bytes)) {
            return Err(format!("match.{} does not match", m.name));
        }
        let number = |f: Option<HeaderField>, fixed| f.map_or(fixed, |f| f.read(p).d * f.scale);
        let whole = |f: Option<HeaderField>, e: &str| match f {
            None => Ok(None),
            Some(f) => f.read(p).whole.map(Some).ok_or_else(|| e.to_string()),
        };
        let mut h = Header {
            kind: Kind::Data,
            fmt: ring_format(samples.fmt),
            fc: number(self.fc, fixed.fc),
            rate: number(self.rate, fixed.rate),
            gain: number(self.gain, fixed.gain),
            ..Default::default()
        };
        check_values(&h)?;
        h.time_ns = self.time_ns.map_or(0, |f| f.read(p).time_ns(f.ty.is_float(), f.scale));
        let index = whole(self.index, "negative sample index")?;
        h.index = index.unwrap_or(0);
        let seq = whole(self.seq, "negative message counter")?;

        let size = samples.fmt.bytes();
        let no_room = "the sample count does not fit in the message";
        let count = match whole(self.count, no_room)? {
            Some(n) if n > (rest.len() / size) as u64 => return Err(no_room.into()),
            Some(n) => n as usize,
            None if rest.len() % size != 0 => {
                return Err(format!("{} bytes after the header are not whole samples of {size} bytes", rest.len()));
            }
            None => rest.len() / size,
        };
        h.count = count as u32; // at most half of the largest max_bytes
        let samples = samples.to_ring(&rest[..count * size], scratch);
        Ok(Decoded { message: Message { h, samples, info: Info::default() }, has_index: index.is_some(), seq })
    }

    pub(super) fn encode(
        &self,
        layout: &SampleLayout,
        h: &Header,
        seq: u64,
        native: SampleFormat,
        samples: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(), String> {
        out.resize(self.bytes, 0);
        for (f, v, name) in [(self.fc, h.fc, "fc"), (self.rate, h.rate, "rate"), (self.gain, h.gain, "gain")] {
            if let Some(f) = f {
                f.write(v, name, out)?;
            }
        }
        if let Some(f) = self.time_ns {
            if !f.ty.is_float() && f.scale == 1.0 && f.ty.bytes() == 8 {
                f.store(h.time_ns, out); // exact: a double has only 53 bits
            } else {
                f.write(h.time_ns as f64, "time_ns", out)?;
            }
        }
        // A counter: its low bits (it wraps, as the subscriber expects).
        for (f, v) in [(self.index, h.index), (self.seq, seq)] {
            if let Some(f) = f {
                f.store(v, out);
            }
        }
        if let Some(f) = self.count {
            f.write((samples.len() / native.bytes()) as f64, "count", out)?;
        }
        for m in &self.matches {
            out[m.offset..][..m.bytes.len()].copy_from_slice(&m.bytes);
        }
        layout.from_ring(native, samples, out);
        Ok(())
    }

    pub(super) fn max_samples(&self, layout: &SampleLayout, limit: usize) -> usize {
        let n = limit.saturating_sub(self.bytes) / layout.fmt.bytes();
        self.count.map_or(n, |f| {
            let bits = 8 * f.ty.bytes() as u32 - u32::from(f.ty.is_signed());
            n.min(usize::try_from(u64::MAX >> (64 - bits)).unwrap_or(usize::MAX))
        })
    }
}
