//! The bit raster (issue #151): the repeat lengths of the bits, patterns in them,
//! and the rows of the raster. A bit is a byte, 0 or 1.
use std::ops::Range;

use bstr::ByteSlice;

/// A repeat length: the bits that are the same as the bit `len` before them, more
/// than chance gives.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BitPeriod {
    pub len: usize,
    /// The fraction of the bits that repeat (1 = all). For frames with random data:
    /// about the part of the frame that is the same in each one (preamble, sync
    /// word, constant fields).
    pub score: f64,
}
/// `bit_periods` uses this many bits, from the first one.
pub const PERIOD_BITS: usize = 1 << 19;

/// The strongest repeat lengths from `min_len` to `max_len`, the strongest first. A
/// multiple of a shorter length with about the same score is left out.
pub fn bit_periods(bits: &[u8], min_len: usize, max_len: usize, max_count: usize) -> Vec<BitPeriod> {
    let bits = &bits[..bits.len().min(PERIOD_BITS)];
    let n = bits.len();
    let max_len = max_len.min(n / 3); // at least 3 rows
    if max_len < 2 || min_len > max_len || max_count == 0 {
        return Vec::new();
    }
    // 64 bits in a word, the first in the least significant bit.
    let mut words = vec![0u64; n / 64 + 2];
    let mut ones = 0;
    for (i, _) in bits.iter().enumerate().filter(|(_, &b)| b != 0) {
        words[i >> 6] |= 1 << (i & 63);
        ones += 1;
    }
    let p = f64::from(ones) / n as f64;
    let chance = p * p + (1.0 - p) * (1.0 - p);
    if chance > 1.0 - 1e-9 {
        return Vec::new(); // all the bits are the same
    }
    // The 64 bits from `pos`.
    let at = |pos: usize| match (pos >> 6, pos & 63) {
        (q, 0) => words[q],
        (q, sh) => words[q] >> sh | words[q + 1] << (64 - sh),
    };
    // Of each lag, from 0 to max_len + 1: how far the bits that agree are over chance,
    // from 0 (chance) to 1 (all), and the standard deviation of that.
    let excess = |lag: usize| {
        if lag == 0 {
            return (0.0, 1.0);
        }
        let m = n - lag;
        let whole: u32 = (0..m / 64).map(|q| (words[q] ^ at(q * 64 + lag)).count_ones()).sum();
        let (i, rest) = (m / 64 * 64, m % 64);
        let last = if rest > 0 { ((at(i) ^ at(i + lag)) & ((1 << rest) - 1)).count_ones() } else { 0 };
        let agree = 1.0 - f64::from(whole + last) / m as f64;
        ((agree - chance) / (1.0 - chance), (chance * (1.0 - chance) / m as f64).sqrt() / (1.0 - chance))
    };
    let (ex, sigma): (Vec<f64>, Vec<f64>) = (0..=max_len + 1).map(excess).unzip();
    // The peaks: over the noise (6 sigma) and over 2 %, and not lower than a neighbor.
    let peaks: Vec<usize> = (1..=max_len)
        .filter(|&l| ex[l] > ex[l - 1] && ex[l] >= ex[l + 1] && ex[l] > 6.0 * sigma[l] && ex[l] > 0.02)
        .collect();
    // A multiple of a shorter peak with about the same score repeats because the shorter one does.
    let multiple = |l: usize| peaks.iter().take_while(|&&s| s < l).any(|&s| l % s == 0 && ex[s] >= 0.85 * ex[l]);
    let mut found: Vec<BitPeriod> =
        peaks.iter().filter(|&&l| l >= min_len && !multiple(l)).map(|&len| BitPeriod { len, score: ex[len] }).collect();
    found.sort_by(|a, b| b.score.total_cmp(&a.score));
    // A stronger length P makes the bits repeat at L too when they repeat at L mod P
    // (for frames of P bits, a part of one frame is the same as another part of the
    // next frame). Such lengths, and the weak ones, are left out.
    let mut kept: Vec<BitPeriod> = Vec::new();
    for c in found {
        if kept.first().is_some_and(|k| c.score < 0.25 * k.score) {
            break;
        }
        let echo = |p: &BitPeriod| {
            let rem = c.len % p.len;
            c.len > p.len && (rem == 0 || ex[rem] >= 0.85 * c.score)
        };
        if !kept.iter().any(echo) {
            kept.push(c);
        }
        if kept.len() == max_count {
            break;
        }
    }
    kept
}

/// "0110 1001", or hexadecimal "0x2dd4" (4 bits for each digit). Spaces and _ are
/// left out. `None` for other characters.
pub fn parse_bit_pattern(s: &[u8]) -> Option<Vec<u8>> {
    let s = s.trim_start_with(|c| c == ' ');
    let hex = s.strip_prefix(b"0x").or_else(|| s.strip_prefix(b"0X"));
    let mut out = Vec::new();
    for &c in hex.unwrap_or(s).iter().filter(|c| !matches!(c, b' ' | b'_')) {
        match (hex, c) {
            (Some(_), c) => {
                let v = char::from(c).to_digit(16)?;
                out.extend((0..4).rev().map(|k| (v >> k & 1) as u8));
            }
            (None, b'0' | b'1') => out.push(c - b'0'),
            _ => return None,
        }
    }
    Some(out)
}

/// The starts of `pattern` in `bits` (each bit turned over with `invert`), that do
/// not overlap, at most `max_hits`.
pub fn find_bits(bits: &[u8], pattern: &[u8], invert: bool, max_hits: usize) -> Vec<usize> {
    let mut hits = Vec::new();
    let x = u8::from(invert);
    let mut i = 0;
    while !pattern.is_empty() && i + pattern.len() <= bits.len() && hits.len() < max_hits {
        if bits[i..].iter().zip(pattern).all(|(b, p)| b ^ x == *p) {
            hits.push(i);
            i += pattern.len();
        } else {
            i += 1;
        }
    }
    hits
}

/// The rows of the raster, of `width` bits. With `starts`: a row at each one (to
/// the next start at most); else at 0, width, 2 width ... Each start moves by
/// `offset` bits. Column c of a row is bit start + c, for the bits that there are
/// (the start can be before bit 0).
pub fn bit_rows(bits: usize, width: usize, offset: i64, starts: Option<&[usize]>) -> Vec<Range<i64>> {
    let (n, w) = (bits as i64, width as i64);
    if w < 1 || n == 0 {
        return Vec::new();
    }
    let cut = |a: i64, b: i64| Some(a..b.min(n)).filter(|r| r.end > a.max(0));
    match starts {
        Some(starts) => {
            let at = |k: usize| starts.get(k).map(|&s| s as i64 + offset);
            let row = |k: usize| at(k).and_then(|a| cut(a, (a + w).min(at(k + 1).unwrap_or(i64::MAX))));
            (0..starts.len()).filter_map(row).collect()
        }
        // The first row ends at offset (mod width).
        None => {
            let a = offset % w;
            let first = if a > 0 { a - w } else { a };
            (first..n).step_by(width).filter_map(|a| cut(a, a + w)).collect()
        }
    }
}
