//! Helpers of the tests.
#![allow(dead_code)]
use wvt_net::format::{self, Decoded, StreamFormat};
use wvt_net::wire::Header;

pub const EXAMPLES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../config");

pub fn hex(s: &str) -> Vec<u8> {
    s.as_bytes().chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap()).collect()
}
pub fn ci16(values: &[i16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}
pub fn to_i16(b: &[u8]) -> Vec<i16> {
    b.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect()
}
pub fn cf32(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}
pub fn to_f32(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

/// A format file, and its warnings.
#[track_caller]
pub fn format(text: &str) -> StreamFormat {
    let e = format::parse(text.as_bytes(), b"test.ini");
    assert_eq!(e.warnings, [""; 0], "{text}");
    e.format.unwrap_or_else(|e| panic!("{e}\n{text}"))
}
#[track_caller]
pub fn format_error(text: &str, want: &str) {
    match format::parse(text.as_bytes(), b"test.ini").format {
        Ok(_) => panic!("no error '{want}':\n{text}"),
        Err(e) => assert!(e.starts_with("test.ini:") && e.contains(want), "'{e}' without '{want}'"),
    }
}
pub fn example(id: &str) -> StreamFormat {
    format::resolve(EXAMPLES.as_bytes(), id).unwrap()
}
/// A message decoded, without the borrow.
#[derive(Debug, Clone, PartialEq)]
pub struct Got {
    pub h: Header,
    pub samples: Vec<u8>,
    pub has_index: bool,
    pub seq: Option<u64>,
    /// The samples are the bytes of the message itself.
    pub in_place: bool,
}
pub fn decode(f: &StreamFormat, message: &[u8]) -> Result<Got, String> {
    let mut scratch = Vec::new();
    let Decoded { message: m, has_index, seq } = f.decode(message, &mut scratch)?;
    let in_place = message.as_ptr_range().contains(&m.samples.as_ptr());
    Ok(Got { h: m.h, samples: m.samples.to_vec(), has_index, seq, in_place })
}
#[track_caller]
pub fn decode_error(f: &StreamFormat, message: &[u8], want: &str) {
    let e = decode(f, message).expect_err(want);
    assert!(e.contains(want), "'{e}' without '{want}'");
}
