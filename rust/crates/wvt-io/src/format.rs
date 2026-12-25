//! Sample formats: names, sizes, and the conversion to and from complex floats.

/// A complex sample, I and Q, full scale = 1.
pub type Cf32 = [f32; 2];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum SampleFormat {
    #[default]
    Cf32,
    Ci16,
    Ci8,
    Cu8,
    Cf64,
    Ci32,
}

impl SampleFormat {
    pub const ALL: [SampleFormat; 6] = [Self::Cf32, Self::Ci16, Self::Ci8, Self::Cu8, Self::Cf64, Self::Ci32];

    pub fn name(self) -> &'static str {
        match self {
            Self::Cf32 => "cf32 (complex float32)",
            Self::Ci16 => "ci16 (complex int16)",
            Self::Ci8 => "ci8 (complex int8)",
            Self::Cu8 => "cu8 (complex uint8, RTL-SDR)",
            Self::Cf64 => "cf64 (complex float64)",
            Self::Ci32 => "ci32 (complex int32)",
        }
    }
    /// "cf32"
    pub fn short(self) -> &'static str {
        self.name().split(' ').next().unwrap_or_default()
    }
    /// Bytes of one complex sample.
    pub fn bytes(self) -> usize {
        match self {
            Self::Ci8 | Self::Cu8 => 2,
            Self::Ci16 => 4,
            Self::Cf32 | Self::Ci32 => 8,
            Self::Cf64 => 16,
        }
    }
}

/// "cf32", "ci16_be", "sc16", "rtl" ... and whether the name ends with "_be".
pub fn parse_format_name(name: &[u8]) -> Option<(SampleFormat, bool)> {
    use SampleFormat::*;
    let s = name.to_ascii_lowercase();
    let starts = |p: &[&str]| p.iter().any(|p| s.starts_with(p.as_bytes()));
    let is = |p: &[&str]| p.iter().any(|p| s == p.as_bytes());
    let f = if starts(&["cf32"]) || is(&["fc32", "f32", "float", "cfile"]) {
        Cf32
    } else if starts(&["cf64"]) || is(&["fc64", "f64", "double"]) {
        Cf64
    } else if starts(&["ci16", "cs16"]) || is(&["sc16", "s16", "i16", "int16"]) {
        Ci16
    } else if starts(&["ci32", "cs32"]) || is(&["sc32", "s32", "i32", "int32"]) {
        Ci32
    } else if starts(&["ci8", "cs8"]) || is(&["sc8", "s8", "i8", "int8"]) {
        Ci8
    } else if starts(&["cu8"]) || is(&["u8", "uint8", "rtl"]) {
        Cu8
    } else {
        return None;
    };
    Some((f, s.ends_with(b"_be")))
}

/// How to read the raw bytes of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FormatParams {
    pub fmt: SampleFormat,
    pub header_bytes: i64,
    pub swap_iq: bool,
    pub big_endian: bool,
}

impl FormatParams {
    /// "cf32_le": the short name, as in SigMF and the chain files.
    pub fn datatype(&self) -> String {
        format!("{}_{}", self.fmt.short(), if self.big_endian { "be" } else { "le" })
    }
}

/// Decodes packed samples (the header size in `fp` is ignored) into floats of
/// about [-1, 1], as many as fit in both slices.
pub fn decode(fp: &FormatParams, src: &[u8], out: &mut [Cf32]) {
    /// One loop for each format and byte order, so that the compiler can use SIMD.
    fn run<const N: usize, const B: usize>(swap_iq: bool, src: &[u8], out: &mut [Cf32], part: impl Fn([u8; B]) -> f32) {
        const { assert!(N == 2 * B) };
        for (s, o) in src.chunks_exact(N).zip(out.iter_mut()) {
            let re = part(std::array::from_fn(|k| s[k]));
            let im = part(std::array::from_fn(|k| s[B + k]));
            *o = [re, im];
        }
        if swap_iq {
            out.iter_mut().take(src.len() / N).for_each(|s| s.swap(0, 1));
        }
    }
    let (q, be) = (fp.swap_iq, fp.big_endian);
    let i32_part = |v: i32| (f64::from(v) * (1.0 / 2147483648.0)) as f32;
    let i16_part = |v: i16| f32::from(v) * (1.0 / 32768.0);
    match (fp.fmt, be) {
        (SampleFormat::Cf32, false) => run::<8, 4>(q, src, out, f32::from_le_bytes),
        (SampleFormat::Cf32, true) => run::<8, 4>(q, src, out, f32::from_be_bytes),
        (SampleFormat::Cf64, false) => run::<16, 8>(q, src, out, |b| f64::from_le_bytes(b) as f32),
        (SampleFormat::Cf64, true) => run::<16, 8>(q, src, out, |b| f64::from_be_bytes(b) as f32),
        (SampleFormat::Ci16, false) => run::<4, 2>(q, src, out, |b| i16_part(i16::from_le_bytes(b))),
        (SampleFormat::Ci16, true) => run::<4, 2>(q, src, out, |b| i16_part(i16::from_be_bytes(b))),
        (SampleFormat::Ci32, false) => run::<8, 4>(q, src, out, |b| i32_part(i32::from_le_bytes(b))),
        (SampleFormat::Ci32, true) => run::<8, 4>(q, src, out, |b| i32_part(i32::from_be_bytes(b))),
        (SampleFormat::Ci8, _) => run::<2, 1>(q, src, out, |b| f32::from(b[0] as i8) * (1.0 / 128.0)),
        (SampleFormat::Cu8, _) => run::<2, 1>(q, src, out, |b| (f32::from(b[0]) - 127.5) * (1.0 / 127.5)),
    }
}

/// The inverse: little-endian packed samples. Integer formats clip at full scale, and NaN is 0.
pub fn encode(fmt: SampleFormat, samples: &[Cf32], out: &mut Vec<u8>) {
    fn run<const B: usize>(samples: &[Cf32], out: &mut Vec<u8>, part: impl Fn(f32) -> [u8; B]) {
        out.reserve(samples.len() * 2 * B);
        for s in samples {
            out.extend_from_slice(&part(s[0]));
            out.extend_from_slice(&part(s[1]));
        }
    }
    // `as` clips to the range of the integer and makes NaN 0.
    match fmt {
        SampleFormat::Cf32 => run(samples, out, f32::to_le_bytes),
        SampleFormat::Cf64 => run(samples, out, |v| f64::from(v).to_le_bytes()),
        SampleFormat::Ci16 => run(samples, out, |v| ((v * 32768.0).round_ties_even() as i16).to_le_bytes()),
        SampleFormat::Ci32 => {
            run(samples, out, |v| ((f64::from(v) * 2147483648.0).round_ties_even() as i32).to_le_bytes());
        }
        SampleFormat::Ci8 => run(samples, out, |v| ((v * 128.0).round_ties_even() as i8).to_le_bytes()),
        SampleFormat::Cu8 => run(samples, out, |v| {
            let v = if v.is_nan() { 0.0 } else { v };
            [scale_offset(v, 127.5, 127.5).round_ties_even() as u8]
        }),
    }
}

/// v * scale + offset. The C++ compilers fuse this into one rounding on arm64,
/// and not on x86-64; the output files are the same only if this does too.
#[inline(always)]
fn scale_offset(v: f32, scale: f32, offset: f32) -> f32 {
    if cfg!(target_arch = "aarch64") {
        v.mul_add(scale, offset)
    } else {
        v * scale + offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(parse_format_name(b"ci16_le"), Some((SampleFormat::Ci16, false)));
        assert_eq!(parse_format_name(b"CF32_BE"), Some((SampleFormat::Cf32, true)));
        assert_eq!(parse_format_name(b"rtl"), Some((SampleFormat::Cu8, false)));
        assert_eq!(parse_format_name(b"ri16_le"), None);
        let fp = FormatParams { fmt: SampleFormat::Ci16, big_endian: true, ..Default::default() };
        assert_eq!(fp.datatype(), "ci16_be");
    }

    #[test]
    fn round_trips() {
        let x = [[0.5, -0.25], [-1.0, 0.0], [0.125, 0.75]];
        for fmt in SampleFormat::ALL {
            let mut b = Vec::new();
            encode(fmt, &x, &mut b);
            assert_eq!(b.len(), 3 * fmt.bytes());
            let mut y = [[9f32; 2]; 3];
            decode(&FormatParams { fmt, ..Default::default() }, &b, &mut y);
            let tol = if matches!(fmt, SampleFormat::Cu8) { 0.5 / 127.5 + 1e-6 } else { 0.0 };
            for (a, b) in x.iter().flatten().zip(y.iter().flatten()) {
                assert!((a - b).abs() <= tol, "{fmt:?}: {a} {b}");
            }
            let mut z = [[0f32; 2]; 3];
            decode(&FormatParams { fmt, swap_iq: true, ..Default::default() }, &b, &mut z);
            assert!(y.iter().zip(&z).all(|(y, z)| y[0] == z[1] && y[1] == z[0]));
        }
    }

    #[test]
    fn clips() {
        let mut b = Vec::new();
        encode(SampleFormat::Ci16, &[[2.0, -2.0], [f32::NAN, f32::INFINITY]], &mut b);
        assert_eq!(b, [0xff, 0x7f, 0x00, 0x80, 0, 0, 0xff, 0x7f]);
        b.clear();
        encode(SampleFormat::Cu8, &[[f32::NAN, -9.0]], &mut b);
        assert_eq!(b, [128, 0]);
    }
}
