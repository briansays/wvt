//! The layout of the samples in a message, to and from the sample formats of the ring.
use wvt_io::format::{decode, encode, Cf32, FormatParams, SampleFormat};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SampleLayout {
    pub fmt: SampleFormat,
    pub big_endian: bool,
    /// Q before I.
    pub swap_iq: bool,
}

/// What the ring holds for samples in `f`.
pub fn ring_format(f: SampleFormat) -> SampleFormat {
    match f {
        SampleFormat::Cu8 | SampleFormat::Ci16 => f,
        _ => SampleFormat::Cf32,
    }
}

/// Samples converted at a time.
const CHUNK: usize = 1024;

impl SampleLayout {
    pub fn little(fmt: SampleFormat, swap_iq: bool) -> Self {
        SampleLayout { fmt, big_endian: false, swap_iq }
    }
    /// The bytes of each value are in the other order (8-bit values have none).
    fn swap_bytes(&self) -> bool {
        self.big_endian && self.fmt.bytes() > 2
    }
    /// The samples are in the ring's format as they are.
    pub fn is_plain(&self) -> bool {
        ring_format(self.fmt) == self.fmt && !self.swap_iq && !self.swap_bytes()
    }

    /// Samples of this layout in the ring's format: `body`, or `scratch`.
    pub fn to_ring<'a>(&self, body: &'a [u8], scratch: &'a mut Vec<u8>) -> &'a [u8] {
        if self.is_plain() {
            return body;
        }
        self.convert(body, scratch);
        scratch
    }
    pub fn convert(&self, body: &[u8], out: &mut Vec<u8>) {
        out.clear();
        if ring_format(self.fmt) == self.fmt {
            out.extend_from_slice(body);
            self.reorder(out);
            return;
        }
        let fp = FormatParams { fmt: self.fmt, header_bytes: 0, swap_iq: self.swap_iq, big_endian: self.big_endian };
        let mut x = [Cf32::default(); CHUNK];
        for body in body.chunks(CHUNK * self.fmt.bytes()) {
            let x = &mut x[..body.len() / self.fmt.bytes()];
            decode(&fp, body, x);
            encode(SampleFormat::Cf32, x, out);
        }
    }
    /// Adds samples that are in the format `native` of the ring to `out`, in this layout.
    pub fn from_ring(&self, native: SampleFormat, samples: &[u8], out: &mut Vec<u8>) {
        let start = out.len();
        if native == self.fmt {
            out.extend_from_slice(samples);
        } else {
            let fp = FormatParams { fmt: native, ..Default::default() };
            let mut x = [Cf32::default(); CHUNK];
            for samples in samples.chunks(CHUNK * native.bytes()) {
                let x = &mut x[..samples.len() / native.bytes()];
                decode(&fp, samples, x);
                encode(self.fmt, x, out);
            }
        }
        self.reorder(&mut out[start..]);
    }
    /// Swaps I and Q, and the bytes of each value, if the layout says so. It is its own
    /// inverse.
    fn reorder(&self, samples: &mut [u8]) {
        let half = self.fmt.bytes() / 2;
        if self.swap_bytes() {
            samples.chunks_exact_mut(half).for_each(<[u8]>::reverse);
        }
        if self.swap_iq {
            for s in samples.chunks_exact_mut(2 * half) {
                let (i, q) = s.split_at_mut(half);
                i.swap_with_slice(q);
            }
        }
    }
}
