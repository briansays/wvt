//! Messages in Protocol Buffers (issue #118). The format file names the fields by number;
//! a dotted path reaches a field in a sub-message.
use bstr::BString;
use wvt_common::num::strtod;
use wvt_io::format::SampleFormat;

use super::header::{does_not_fit, Value};
use super::parse::whole;
use super::samples::{ring_format, SampleLayout};
use super::{Decoded, Fixed};
use crate::pb::{self, Wire};
use crate::wire::{check_values, Header, Info, Kind, Message};

/// The scalar types of Protobuf. The wire format alone does not tell them apart (int32
/// and sint32 are both varints), so the file names one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtoType {
    Double,
    Float,
    Int32,
    Int64,
    Uint32,
    Uint64,
    Sint32,
    Sint64,
    Fixed32,
    Fixed64,
    Sfixed32,
    Sfixed64,
    Bool,
    Enum,
    Bytes,
    String,
}
use ProtoType as T;
impl ProtoType {
    const NAMES: [(&'static str, T); 16] = [
        ("double", T::Double),
        ("float", T::Float),
        ("int32", T::Int32),
        ("int64", T::Int64),
        ("uint32", T::Uint32),
        ("uint64", T::Uint64),
        ("sint32", T::Sint32),
        ("sint64", T::Sint64),
        ("fixed32", T::Fixed32),
        ("fixed64", T::Fixed64),
        ("sfixed32", T::Sfixed32),
        ("sfixed64", T::Sfixed64),
        ("bool", T::Bool),
        ("enum", T::Enum),
        ("bytes", T::Bytes),
        ("string", T::String),
    ];
    /// In lower case.
    pub fn parse(s: &str) -> Option<T> {
        Self::NAMES.iter().find(|n| n.0 == s).map(|n| n.1)
    }
    pub fn name(self) -> &'static str {
        Self::NAMES.iter().find(|n| n.1 == self).map_or("?", |n| n.0)
    }
    pub fn wire(self) -> Wire {
        match self {
            T::Double | T::Fixed64 | T::Sfixed64 => Wire::I64,
            T::Float | T::Fixed32 | T::Sfixed32 => Wire::I32,
            T::Bytes | T::String => Wire::Len,
            _ => Wire::Varint,
        }
    }
    pub fn is_float(self) -> bool {
        matches!(self, T::Double | T::Float)
    }
    /// int, uint, sint, fixed, sfixed; not bool or enum.
    pub fn is_integer(self) -> bool {
        !matches!(self, T::Double | T::Float | T::Bool | T::Enum | T::Bytes | T::String)
    }
    pub fn is_signed(self) -> bool {
        matches!(self, T::Int32 | T::Int64 | T::Sint32 | T::Sint64 | T::Sfixed32 | T::Sfixed64 | T::Enum)
    }
    fn is_32(self) -> bool {
        matches!(self, T::Int32 | T::Uint32 | T::Sint32 | T::Fixed32 | T::Sfixed32 | T::Enum)
    }
    /// The largest whole number that fits.
    fn max(self) -> u64 {
        match self {
            T::Bool => 1,
            _ => u64::MAX >> (64 - self.counter_bits()),
        }
    }
    /// The bits of a counter (a signed type: one less, so that a counter that wraps is
    /// never negative).
    pub fn counter_bits(self) -> u32 {
        let bits = if self.is_32() { 32 } else { 64 };
        bits - u32::from(self.is_signed())
    }

    fn value(self, raw: u64) -> Value {
        match self {
            T::Double => Value::float(f64::from_bits(raw)),
            T::Float => Value::float(f32::from_bits(raw as u32).into()),
            T::Int32 | T::Enum | T::Sfixed32 => Value::signed((raw as i32).into()),
            T::Int64 | T::Sfixed64 => Value::signed(raw as i64),
            T::Sint32 => Value::signed((pb::unzigzag(u64::from(raw as u32)) as i32).into()),
            T::Sint64 => Value::signed(pb::unzigzag(raw)),
            T::Uint32 | T::Fixed32 => Value::unsigned(u64::from(raw as u32)),
            T::Bool => Value::unsigned((raw != 0).into()),
            _ => Value::unsigned(raw),
        }
    }
    /// A whole number (`-mag` when `negative`) as it is on the wire. `None`: it does not fit.
    fn raw_whole(self, negative: bool, mag: u64) -> Option<u64> {
        if negative {
            let limit = if self.is_32() { 1 << 31 } else { 1 << 63 };
            if !self.is_signed() || mag > limit {
                return None;
            }
            let v = mag.wrapping_neg() as i64;
            return Some(match self {
                T::Sint32 | T::Sint64 => pb::zigzag(v),
                T::Sfixed32 => u64::from(v as u32),
                // int32 and enum too: sign-extended to 64 bits.
                _ => v as u64,
            });
        }
        let zigzag = matches!(self, T::Sint32 | T::Sint64);
        (mag <= self.max()).then(|| if zigzag { pb::zigzag(mag as i64) } else { mag })
    }
    fn raw_number(self, v: f64) -> Option<u64> {
        match self {
            T::Double => Some(v.to_bits()),
            T::Float => Some((v as f32).to_bits().into()),
            _ => {
                let r = v.round_ties_even();
                if r.abs() < 1.8e19 {
                    self.raw_whole(r < 0.0, r.abs() as u64)
                } else {
                    None
                }
            }
        }
    }
    /// A counter: its low bits, never negative.
    fn raw_counter(self, v: u64) -> u64 {
        self.raw_whole(false, v & self.max()).unwrap_or(0)
    }
    /// The number `text` as it is on the wire, for a match.
    pub(super) fn raw_text(self, text: &str) -> Result<u64, String> {
        let bad = || format!("bad value '{text}'");
        if self.is_float() {
            return number(text.as_bytes()).and_then(|v| self.raw_number(v)).ok_or_else(bad);
        }
        if self == T::Bool && matches!(text, "true" | "false") {
            return Ok((text == "true").into());
        }
        let (negative, digits) = text.strip_prefix('-').map_or((false, text), |d| (true, d));
        let mag = whole(digits.as_bytes()).ok_or_else(bad)?;
        self.raw_whole(negative, mag).ok_or_else(|| format!("{text} does not fit in {}", self.name()))
    }
}

/// A number in base units: "2.4e6", "-20". No SI suffixes; not outside of a double's range.
pub(super) fn number(s: &[u8]) -> Option<f64> {
    let (v, used) = strtod(s)?;
    let zero = || !s.iter().take_while(|c| !matches!(c, b'e' | b'E' | b'p' | b'P')).any(|c| matches!(c, b'1'..=b'9'));
    (used == s.len() && v.is_finite() && (v.abs() >= f64::MIN_POSITIVE || zero())).then_some(v)
}

/// A field: its type and the path of field numbers (more than one for a field in a
/// sub-message).
#[derive(Debug, Clone, PartialEq)]
pub struct ProtoField {
    pub ty: ProtoType,
    pub path: Vec<u32>,
    /// The names of the path, with proto = FILE ("iq.rate_hz"); else empty.
    pub name: String,
    /// fc, rate, gain, time_ns only.
    pub scale: f64,
    /// Samples: how the publisher writes them (both are read).
    pub packed: bool,
}
impl ProtoField {
    pub fn label(&self) -> String {
        if self.name.is_empty() {
            path_text(&self.path)
        } else {
            self.name.clone()
        }
    }
    fn number(&self) -> u32 {
        last(&self.path)
    }
}
fn last(path: &[u32]) -> u32 {
    path.last().copied().unwrap_or(0)
}
pub(super) fn path_text(path: &[u32]) -> String {
    path.iter().map(u32::to_string).collect::<Vec<_>>().join(".")
}

/// A value that each message must have, else it is not of this format.
#[derive(Debug, Clone, PartialEq)]
pub struct ProtoMatch {
    pub name: String,
    pub ty: ProtoType,
    pub path: Vec<u32>,
    pub value: MatchValue,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchValue {
    /// As it is on the wire (the varint, or the bits).
    Raw(u64),
    Text(BString),
    /// The field is there.
    Present,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Samples {
    /// I and Q in turns.
    Interleaved(ProtoField),
    /// Two arrays of the same type and length.
    Split { i: ProtoField, q: ProtoField },
}
impl Samples {
    pub fn ty(&self) -> ProtoType {
        match self {
            Samples::Interleaved(f) | Samples::Split { i: f, .. } => f.ty,
        }
    }
    fn fields(&self) -> Vec<&ProtoField> {
        match self {
            Samples::Interleaved(f) => vec![f],
            Samples::Split { i, q } => vec![i, q],
        }
    }
}

/// The .proto file of a format (proto = FILE).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaName {
    /// As in the format file.
    pub file: String,
    /// The full name of the message in it.
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProtoLayout {
    pub schema: Option<SchemaName>,
    pub matches: Vec<ProtoMatch>,
    pub fc: Option<ProtoField>,
    pub rate: Option<ProtoField>,
    pub gain: Option<ProtoField>,
    pub time_ns: Option<ProtoField>,
    pub index: Option<ProtoField>,
    pub seq: Option<ProtoField>,
    pub samples: Samples,
}

fn under(path: &[u32], prefix: &[u32]) -> bool {
    path.len() > prefix.len() && path.starts_with(prefix)
}

/// A part of an array: a packed (or bytes) value, or one element of an unpacked field.
enum Chunk<'a> {
    Packed(&'a [u8]),
    Element(u64),
}
#[derive(Default)]
struct Found<'a> {
    seen: bool,
    raw: u64,
    data: &'a [u8],
}

/// What the decoder looks for in a message.
struct Walk<'f, 'a> {
    scalars: Vec<(&'f ProtoField, Option<u64>)>,
    matches: Vec<(&'f ProtoMatch, Found<'a>)>,
    arrays: Vec<(&'f ProtoField, Vec<Chunk<'a>>)>,
    prefix: Vec<u32>,
}
impl<'a> Walk<'_, 'a> {
    /// A field that the format has, and its value if the message has it.
    fn scalar<'x>(&self, f: &'x Option<ProtoField>) -> Option<(&'x ProtoField, Option<u64>)> {
        let f = f.as_ref()?;
        self.scalars.iter().find(|s| std::ptr::eq(s.0, f)).map(|s| (f, s.1))
    }
    /// A field below the prefix is wanted.
    fn wanted(&self) -> bool {
        self.scalars.iter().any(|s| under(&s.0.path, &self.prefix))
            || self.matches.iter().any(|m| under(&m.0.path, &self.prefix))
            || self.arrays.iter().any(|a| under(&a.0.path, &self.prefix))
    }
    fn run(&mut self, message: &'a [u8]) -> Result<(), String> {
        let mut reader = pb::Reader(message);
        while let Some(fd) = reader.next_field()? {
            let expect = |want: Wire, path: &[u32], ty: T| match fd.wire == want {
                true => Ok(()),
                false => Err(format!(
                    "field {} ({}) has the wire type {}, not {}",
                    path_text(path),
                    ty.name(),
                    fd.wire.name(),
                    want.name()
                )),
            };
            self.prefix.push(fd.number);
            for (f, raw) in self.scalars.iter_mut().filter(|s| s.0.path == self.prefix) {
                expect(f.ty.wire(), &f.path, f.ty)?;
                *raw = Some(fd.value); // the last one wins, as in Protobuf
            }
            for (m, found) in self.matches.iter_mut().filter(|m| m.0.path == self.prefix) {
                found.seen = true;
                if m.value != MatchValue::Present {
                    expect(m.ty.wire(), &m.path, m.ty)?;
                    (found.raw, found.data) = (fd.value, fd.data);
                }
            }
            for (f, chunks) in self.arrays.iter_mut().filter(|a| a.0.path == self.prefix) {
                chunks.push(if fd.wire != Wire::Len && fd.wire == f.ty.wire() {
                    Chunk::Element(fd.value)
                } else {
                    expect(Wire::Len, &f.path, f.ty)?;
                    Chunk::Packed(fd.data)
                });
            }
            if self.wanted() {
                if fd.wire != Wire::Len {
                    return Err(format!(
                        "field {} is not a sub-message (wire type {})",
                        path_text(&self.prefix),
                        fd.wire.name()
                    ));
                }
                self.run(fd.data)?;
            }
            self.prefix.pop();
        }
        Ok(())
    }
}

/// The elements of an array as raw wire values.
fn elements(f: &ProtoField, chunks: &[Chunk], mut each: impl FnMut(u64) -> Result<(), String>) -> Result<(), String> {
    for c in chunks {
        let mut p = match c {
            Chunk::Element(raw) => {
                each(*raw)?;
                continue;
            }
            Chunk::Packed(p) => *p,
        };
        if f.ty.wire() == Wire::Varint {
            while !p.is_empty() {
                let v = pb::take_varint(&mut p)
                    .ok_or_else(|| format!("field {}: a packed varint is cut off", path_text(&f.path)))?;
                each(v)?;
            }
        } else {
            p.chunks_exact(element_size(f, p)?).try_for_each(|b| each(pb::fixed(b)))?;
        }
    }
    Ok(())
}
/// The size of an element of a fixed size, when the packed value `p` is whole elements.
fn element_size(f: &ProtoField, p: &[u8]) -> Result<usize, String> {
    let size = if f.ty.wire() == Wire::I64 { 8 } else { 4 };
    if p.len() % size != 0 {
        return Err(format!("field {}: {} bytes are not whole {} values", path_text(&f.path), p.len(), f.ty.name()));
    }
    Ok(size)
}
fn count(f: &ProtoField, chunks: &[Chunk]) -> Result<usize, String> {
    let mut n = 0;
    if f.ty.wire() == Wire::Varint {
        elements(f, chunks, |_| {
            n += 1;
            Ok(())
        })?;
    } else {
        for c in chunks {
            n += match c {
                Chunk::Element(_) => 1,
                Chunk::Packed(p) => p.len() / element_size(f, p)?,
            };
        }
    }
    Ok(n)
}

/// The range of the values of an integer sample format.
fn range(f: SampleFormat) -> (i64, i64) {
    match f {
        SampleFormat::Cu8 => (0, 255),
        SampleFormat::Ci8 => (-128, 127),
        SampleFormat::Ci32 => (i32::MIN.into(), i32::MAX.into()),
        _ => (-32768, 32767),
    }
}
/// The elements to `buf`, one each `step` values: as f32 (float and double), or as values
/// of `fmt`.
fn put_elements(
    f: &ProtoField,
    chunks: &[Chunk],
    fmt: SampleFormat,
    buf: &mut [u8],
    start: usize,
    step: usize,
) -> Result<(), String> {
    let size = fmt.bytes() / 2;
    let mut places = buf.chunks_exact_mut(size).skip(start).step_by(step);
    let (lo, hi) = range(fmt);
    elements(f, chunks, |raw| {
        let v = f.ty.value(raw);
        let bytes = if f.ty.is_float() {
            u64::from((v.d as f32).to_bits())
        } else {
            // One above the range stands for all larger values, also in the message.
            let x = v.whole.map_or(v.d as i64, |u| i64::try_from(u).map_or(hi + 1, |u| u.min(hi + 1)));
            if !(lo..=hi).contains(&x) {
                return Err(format!("the sample value {x} does not fit in {}", fmt.name()));
            }
            x as u64
        };
        if let Some(p) = places.next() {
            p.copy_from_slice(&bytes.to_le_bytes()[..size]);
        }
        Ok(())
    })
}

/// One thing that the encoder writes.
enum Item<'a> {
    Raw(Wire, u64),
    Text(&'a [u8]),
    Present,
    /// With its tags.
    Array(Vec<u8>),
}
/// Writes the items below `prefix`, in the order of the field numbers.
fn encode_level(items: &[(&[u32], Item)], prefix: &mut Vec<u32>, out: &mut Vec<u8>) {
    let depth = prefix.len();
    let mut numbers: Vec<u32> = items.iter().filter(|i| under(i.0, prefix)).map(|i| i.0[depth]).collect();
    numbers.sort_unstable();
    numbers.dedup();
    for number in numbers {
        prefix.push(number);
        let mut present = false;
        for (_, item) in items.iter().filter(|i| i.0 == *prefix) {
            match item {
                Item::Raw(wire, raw) => {
                    pb::put_tag(out, number, *wire);
                    pb::put_value(out, *wire, *raw);
                }
                Item::Text(t) => pb::put_len(out, number, t),
                Item::Array(bytes) => out.extend_from_slice(bytes),
                Item::Present => present = true,
            }
        }
        if items.iter().any(|i| under(i.0, prefix)) {
            let mut sub = Vec::new();
            encode_level(items, prefix, &mut sub);
            pb::put_len(out, number, &sub);
        } else if present {
            pb::put_len(out, number, &[]); // an empty sub-message (or string)
        }
        prefix.pop();
    }
}
/// The elements with their tags: packed (one len field) or unpacked (a tag for each).
fn put_array(f: &ProtoField, raws: impl Iterator<Item = u64>, body: &mut Vec<u8>) -> Vec<u8> {
    let (wire, mut out) = (f.ty.wire(), Vec::new());
    if !f.packed {
        for r in raws {
            pb::put_tag(&mut out, f.number(), wire);
            pb::put_value(&mut out, wire, r);
        }
        return out;
    }
    body.clear();
    raws.for_each(|r| pb::put_value(body, wire, r));
    pb::put_len(&mut out, f.number(), body);
    out
}

impl ProtoLayout {
    /// The fields with one value.
    fn scalars(&self) -> impl Iterator<Item = &ProtoField> {
        [&self.fc, &self.rate, &self.gain, &self.time_ns, &self.index, &self.seq].into_iter().flatten()
    }
    /// The type of the elements in the buffer between the message and the ring.
    fn element_format(&self, layout: &SampleLayout) -> SampleFormat {
        if self.samples.ty().is_float() {
            SampleFormat::Cf32
        } else {
            layout.fmt
        }
    }

    pub(super) fn decode<'a>(
        &self,
        layout: &SampleLayout,
        fixed: &Fixed,
        p: &'a [u8],
        scratch: &'a mut Vec<u8>,
    ) -> Result<Decoded<'a>, String> {
        let mut w = Walk {
            scalars: self.scalars().map(|f| (f, None)).collect(),
            matches: self.matches.iter().map(|m| (m, Found::default())).collect(),
            arrays: self.samples.fields().into_iter().map(|f| (f, Vec::new())).collect(),
            prefix: Vec::new(),
        };
        w.run(p)?;

        // A field that is not in the message has the value 0 (proto3 leaves it out).
        for (m, found) in &w.matches {
            let ok = match &m.value {
                MatchValue::Present => found.seen,
                MatchValue::Raw(raw) => found.raw == *raw,
                MatchValue::Text(t) => t == found.data,
            };
            if !ok {
                return Err(format!("match.{} does not match", m.name));
            }
        }
        let number = |f: &Option<ProtoField>, fixed: f64| match w.scalar(f) {
            Some((f, Some(raw))) => f.ty.value(raw).d * f.scale,
            _ => fixed,
        };
        let counter = |f: &Option<ProtoField>, e: &str| match w.scalar(f) {
            None => Ok(None),
            Some((f, raw)) => f.ty.value(raw.unwrap_or(0)).whole.map(Some).ok_or_else(|| e.to_string()),
        };
        let mut h = Header {
            kind: Kind::Data,
            fmt: ring_format(layout.fmt),
            fc: number(&self.fc, fixed.fc),
            rate: number(&self.rate, fixed.rate),
            gain: number(&self.gain, fixed.gain),
            ..Default::default()
        };
        check_values(&h).map_err(|e| match w.scalar(&self.rate) {
            Some((f, None)) if !(h.rate > 0.0) => format!("no rate in the message (field {})", path_text(&f.path)),
            _ => e.into(),
        })?;
        if let Some((f, Some(raw))) = w.scalar(&self.time_ns) {
            h.time_ns = f.ty.value(raw).time_ns(f.ty.is_float(), f.scale);
        }
        let index = counter(&self.index, "negative sample index")?;
        h.index = index.unwrap_or(0);
        let seq = counter(&self.seq, "negative message counter")?;

        let samples = self.decode_samples(layout, &w.arrays, scratch)?;
        h.count = (samples.len() / h.fmt.bytes()) as u32;
        Ok(Decoded { message: Message { h, samples, info: Info::default() }, has_index: index.is_some(), seq })
    }

    fn decode_samples<'a>(
        &self,
        layout: &SampleLayout,
        arrays: &[(&ProtoField, Vec<Chunk<'a>>)],
        scratch: &'a mut Vec<u8>,
    ) -> Result<&'a [u8], String> {
        let (f, chunks) = &arrays[0];
        let one = match chunks[..] {
            [Chunk::Packed(p)] => Some(p),
            _ => None,
        };
        let interleaved = matches!(self.samples, Samples::Interleaved(_));
        if f.ty == T::Bytes {
            let joined: Vec<u8>;
            let body = match one {
                Some(p) => p,
                None => {
                    let parts = chunks.iter().map(|c| if let Chunk::Packed(p) = c { p } else { &[][..] });
                    joined = parts.collect::<Vec<_>>().concat();
                    &joined
                }
            };
            let size = layout.fmt.bytes();
            if body.len() % size != 0 {
                return Err(format!(
                    "field {}: {} bytes are not whole samples of {size} bytes",
                    path_text(&f.path),
                    body.len()
                ));
            }
            if let Some(p) = one {
                return Ok(layout.to_ring(p, scratch));
            }
            layout.convert(body, scratch);
            return Ok(scratch);
        }
        let fmt = self.element_format(layout);
        let layout = SampleLayout::little(fmt, layout.swap_iq && interleaved);
        let n = count(f, chunks)?;
        let mut raw = Vec::new();
        if let [_, (q, q_chunks)] = arrays {
            let nq = count(q, q_chunks)?;
            if n != nq {
                return Err(format!("i has {n} values, q has {nq}"));
            }
            raw.resize(n * fmt.bytes(), 0);
            put_elements(f, chunks, fmt, &mut raw, 0, 2)?;
            put_elements(q, q_chunks, fmt, &mut raw, 1, 2)?;
        } else {
            if n % 2 != 0 {
                return Err(format!("field {} has {n} values: not I and Q pairs", path_text(&f.path)));
            }
            // Packed float in one run, I first: the samples are cf32 in the message.
            if let (T::Float, false, Some(p)) = (f.ty, layout.swap_iq, one) {
                return Ok(p);
            }
            raw.resize(n / 2 * fmt.bytes(), 0);
            put_elements(f, chunks, fmt, &mut raw, 0, 1)?;
        }
        if layout.is_plain() {
            *scratch = raw;
        } else {
            layout.convert(&raw, scratch);
        }
        Ok(scratch)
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
        let mut items: Vec<(&[u32], Item)> = Vec::new();
        let time_exact = |f: &&ProtoField| !f.ty.is_float() && f.scale == 1.0 && f.ty.is_integer() && !f.ty.is_32();
        let time = self.time_ns.as_ref();
        let numbers = [
            (self.fc.as_ref(), h.fc, "fc"),
            (self.rate.as_ref(), h.rate, "rate"),
            (self.gain.as_ref(), h.gain, "gain"),
            (time.filter(|f| !time_exact(f)), h.time_ns as f64, "time_ns"),
        ];
        for (f, v, name) in numbers {
            if let Some(f) = f {
                let raw = f.ty.raw_number(v / f.scale).ok_or_else(|| does_not_fit(name, v / f.scale, f.ty.name()))?;
                items.push((&f.path, Item::Raw(f.ty.wire(), raw)));
            }
        }
        let counters = [(time.filter(time_exact), h.time_ns), (self.index.as_ref(), h.index), (self.seq.as_ref(), seq)];
        for (f, v) in counters {
            if let Some(f) = f {
                items.push((&f.path, Item::Raw(f.ty.wire(), f.ty.raw_counter(v))));
            }
        }
        for m in &self.matches {
            let item = match &m.value {
                MatchValue::Raw(raw) => Item::Raw(m.ty.wire(), *raw),
                MatchValue::Text(t) => Item::Text(t),
                MatchValue::Present => Item::Present,
            };
            items.push((&m.path, item));
        }

        let ty = self.samples.ty();
        let mut buf = Vec::new();
        if ty == T::Bytes {
            layout.from_ring(native, samples, &mut buf);
            let mut field = Vec::new();
            let path = &self.samples.fields()[0].path;
            pb::put_len(&mut field, last(path), &buf);
            items.push((path, Item::Array(field)));
        } else {
            // The samples as cf32 (float, double) or as values of the sample format.
            let fmt = self.element_format(layout);
            let split = matches!(self.samples, Samples::Split { .. });
            SampleLayout::little(fmt, layout.swap_iq && !split).from_ring(native, samples, &mut buf);
            let raw = |b: &[u8]| {
                let v = match fmt {
                    SampleFormat::Cu8 => i64::from(b[0]),
                    SampleFormat::Ci8 => i64::from(b[0] as i8),
                    SampleFormat::Ci32 => i64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]])),
                    SampleFormat::Ci16 => i64::from(i16::from_le_bytes([b[0], b[1]])),
                    _ => {
                        let v = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                        return ty.raw_number(v.into()).unwrap_or(0);
                    }
                };
                ty.raw_whole(v < 0, v.unsigned_abs()).unwrap_or(0) // the parser checks the range
            };
            let fields = self.samples.fields();
            let mut body = Vec::new();
            for (k, f) in fields.iter().enumerate() {
                let values = buf.chunks_exact(fmt.bytes() / 2).skip(k).step_by(fields.len());
                items.push((&f.path, Item::Array(put_array(f, values.map(raw), &mut body))));
            }
        }
        encode_level(&items, &mut Vec::new(), out);
        Ok(())
    }

    /// The most samples in a message of at most `limit` bytes, and the size of such a
    /// message.
    pub(super) fn max_samples(&self, layout: &SampleLayout, limit: usize) -> (usize, usize) {
        // The fixed part: each scalar and match at its largest, and each sub-message's tag
        // and length.
        let mut fixed = 0;
        let mut paths: Vec<&[u32]> = Vec::new();
        for f in self.scalars() {
            let value = match f.ty.wire() {
                Wire::I32 => 4,
                Wire::I64 => 8,
                _ => 10,
            };
            fixed += pb::tag_size(f.number()) + value;
            paths.push(&f.path);
        }
        for m in &self.matches {
            let value = match &m.value {
                MatchValue::Raw(_) => 10,
                MatchValue::Text(t) => 5 + t.len(),
                MatchValue::Present => 1,
            };
            fixed += pb::tag_size(last(&m.path)) + value;
            paths.push(&m.path);
        }
        let mut per_sample = 0;
        let fields = self.samples.fields();
        for f in &fields {
            let tag = pb::tag_size(f.number());
            fixed += tag + 5; // packed or bytes: one tag and length
            paths.push(&f.path);
            per_sample += match f.ty {
                T::Bytes => layout.fmt.bytes(),
                _ => 2 / fields.len() * (element_bytes(f.ty, layout.fmt) + if f.packed { 0 } else { tag }),
            };
        }
        let mut parents: Vec<&[u32]> = paths.iter().flat_map(|p| (1..p.len()).map(|n| &p[..n])).collect();
        parents.sort_unstable();
        parents.dedup();
        fixed += parents.iter().map(|p| pb::tag_size(last(p)) + 5).sum::<usize>();
        let n = limit.saturating_sub(fixed) / per_sample;
        (n, if n > 0 { fixed + n * per_sample } else { 0 })
    }
}

/// The size of one element on the wire, at most.
fn element_bytes(ty: ProtoType, fmt: SampleFormat) -> usize {
    let (lo, hi) = range(fmt);
    match ty.wire() {
        Wire::I32 => 4,
        Wire::I64 => 8,
        _ if matches!(ty, T::Sint32 | T::Sint64) => {
            pb::varint_size(pb::zigzag(lo)).max(pb::varint_size(pb::zigzag(hi)))
        }
        _ if lo < 0 => 10, // int32, int64: a negative value takes 10 bytes
        _ => pb::varint_size(hi as u64),
    }
}
