//! The Protocol Buffers wire format (issue #118): a reader that walks the fields of a
//! message, and the writers that the publisher uses.
//!
//! A message is a list of fields. Each field is a tag (a varint: the field number << 3 |
//! the wire type), then the value. The group wire types (deprecated) are rejected.

pub const MAX_FIELD: u32 = (1 << 29) - 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wire {
    /// 1 to 10 bytes, 7 bits each, low bits first.
    Varint = 0,
    /// 8 bytes, little endian (fixed64, sfixed64, double).
    I64 = 1,
    /// A varint length, then that many bytes (bytes, string, a sub-message, a packed
    /// repeated field).
    Len = 2,
    /// 4 bytes, little endian (fixed32, sfixed32, float).
    I32 = 5,
}
impl Wire {
    pub fn name(self) -> &'static str {
        match self {
            Wire::Varint => "varint",
            Wire::I64 => "i64",
            Wire::Len => "len",
            Wire::I32 => "i32",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field<'a> {
    pub number: u32,
    pub wire: Wire,
    /// The varint or the bits; not for `Len`.
    pub value: u64,
    /// `Len` only.
    pub data: &'a [u8],
}

/// Reads the fields of one message, in order. Every length is checked against the
/// bytes that are left.
pub struct Reader<'a>(pub &'a [u8]);
impl<'a> Reader<'a> {
    pub fn next_field(&mut self) -> Result<Option<Field<'a>>, String> {
        if self.0.is_empty() {
            return Ok(None);
        }
        let tag = take_varint(&mut self.0).ok_or("a field tag is cut off")?;
        let number = tag >> 3;
        if number == 0 || number > MAX_FIELD.into() {
            return Err(format!("bad field number {number}"));
        }
        let error = |what: &str| format!("field {number}: {what}");
        let (wire, value, data) = match tag & 7 {
            0 => {
                let v = take_varint(&mut self.0).ok_or_else(|| error("the varint is cut off"))?;
                (Wire::Varint, v, &[][..])
            }
            w @ (1 | 5) => {
                let (wire, n) = if w == 1 { (Wire::I64, 8) } else { (Wire::I32, 4) };
                let (v, rest) = self.0.split_at_checked(n).ok_or_else(|| error("the value is cut off"))?;
                self.0 = rest;
                (wire, fixed(v), &[][..])
            }
            2 => {
                let len = take_varint(&mut self.0).and_then(|n| usize::try_from(n).ok());
                let split = len.and_then(|n| self.0.split_at_checked(n));
                let (data, rest) = split.ok_or_else(|| error("the length is past the end of the message"))?;
                self.0 = rest;
                (Wire::Len, 0, data)
            }
            w @ (3 | 4) => return Err(error(&format!("wire type {w} (group) is not supported"))),
            w => return Err(error(&format!("wire type {w} is not valid"))),
        };
        Ok(Some(Field { number: number as u32, wire, value, data }))
    }
}

/// Little-endian bits of 4 or 8 bytes.
pub fn fixed(b: &[u8]) -> u64 {
    b.iter().rev().fold(0, |v, &b| v << 8 | u64::from(b))
}
/// Takes a varint from the start of `p`. `None` if it is cut off or longer than 10 bytes.
pub fn take_varint(p: &mut &[u8]) -> Option<u64> {
    let mut v = 0;
    for (i, &b) in p.iter().take(10).enumerate() {
        v |= u64::from(b & 0x7f) << (7 * i);
        if b & 0x80 == 0 {
            *p = &p[i + 1..];
            return Some(v);
        }
    }
    None
}

pub fn zigzag(v: i64) -> u64 {
    (v << 1 ^ v >> 63) as u64
}
pub fn unzigzag(v: u64) -> i64 {
    (v >> 1) as i64 ^ -((v & 1) as i64)
}

pub fn varint_size(v: u64) -> usize {
    (64 - (v | 1).leading_zeros()).div_ceil(7) as usize
}
pub fn tag_size(number: u32) -> usize {
    varint_size(u64::from(number) << 3)
}
pub fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}
pub fn put_tag(out: &mut Vec<u8>, number: u32, w: Wire) {
    put_varint(out, u64::from(number) << 3 | w as u64);
}
/// A value, without its tag; not for `Len`.
pub fn put_value(out: &mut Vec<u8>, w: Wire, raw: u64) {
    match w {
        Wire::Varint => put_varint(out, raw),
        Wire::I32 => out.extend_from_slice(&(raw as u32).to_le_bytes()),
        Wire::I64 => out.extend_from_slice(&raw.to_le_bytes()),
        Wire::Len => {}
    }
}
/// A `Len` field: the tag, the length, the bytes.
pub fn put_len(out: &mut Vec<u8>, number: u32, data: &[u8]) {
    put_tag(out, number, Wire::Len);
    put_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}
