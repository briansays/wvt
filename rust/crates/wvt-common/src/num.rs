//! Numbers as text, with the rules of the C library: `printf` `%g`, `strtod`,
//! and the SI numbers of the user interface (`fmtSI`, `parseSI`).

/// `printf("%.{prec}g", v)` for a finite or non-finite `v`.
pub fn fmt_g(v: f64, prec: usize) -> String {
    if !v.is_finite() {
        return non_finite(v);
    }
    let prec = prec.max(1);
    let sci = format!("{:.*e}", prec - 1, v);
    let (mantissa, exp) = sci.split_once('e').expect("LowerExp always writes an exponent");
    let exp: i32 = exp.parse().expect("LowerExp writes a decimal exponent");
    if exp < -4 || exp >= prec as i32 {
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", trim_fraction(mantissa), exp.abs())
    } else {
        let decimals = (prec as i32 - 1 - exp) as usize;
        trim_fraction(&format!("{v:.decimals$}")).to_string()
    }
}

/// `printf("%.{prec}f", v)`.
pub fn fmt_f(v: f64, prec: usize) -> String {
    if v.is_finite() {
        format!("{v:.prec$}")
    } else {
        non_finite(v)
    }
}

fn non_finite(v: f64) -> String {
    let s = if v.is_nan() { "nan" } else { "inf" };
    if v.is_sign_negative() && !v.is_nan() {
        format!("-{s}")
    } else {
        s.to_string()
    }
}

/// Without the zeros at the end of the fraction, and without a bare '.'.
fn trim_fraction(s: &str) -> &str {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.')
    } else {
        s
    }
}

/// `printf("%.6f", v)` without trailing zeros, keeping at least `keep` decimals.
pub fn trimmed(v: f64, keep: usize) -> String {
    if !v.is_finite() {
        return non_finite(v);
    }
    let mut s = format!("{v:.6}");
    let dot = s.find('.').expect("six decimals were asked for");
    while s.len() > dot + 1 + keep && s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    s
}

/// C `isspace` in the C locale.
pub fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// C `strtod`: the number at the start of `s` (after white space) and the
/// number of bytes read. `None` when there is no number. A NUL ends the text.
pub fn strtod(s: &[u8]) -> Option<(f64, usize)> {
    let at = |i: usize| s.get(i).copied().unwrap_or(0);
    let mut i = 0;
    while is_space(at(i)) {
        i += 1;
    }
    let negative = at(i) == b'-';
    if matches!(at(i), b'+' | b'-') {
        i += 1;
    }
    let signed = |v: f64| if negative { -v } else { v };
    let word = |w: &[u8]| s.len() >= i + w.len() && s[i..i + w.len()].eq_ignore_ascii_case(w);
    if word(b"infinity") {
        return Some((signed(f64::INFINITY), i + 8));
    }
    if word(b"inf") {
        return Some((signed(f64::INFINITY), i + 3));
    }
    if word(b"nan") {
        i += 3;
        // nan(chars)
        if at(i) == b'(' {
            let mut k = i + 1;
            while at(k).is_ascii_alphanumeric() || at(k) == b'_' {
                k += 1;
            }
            if at(k) == b')' {
                i = k + 1;
            }
        }
        return Some((f64::NAN, i));
    }
    if at(i) == b'0' && matches!(at(i + 1), b'x' | b'X') {
        if let Some((v, end)) = hex_float(s, i + 2) {
            return Some((signed(v), end));
        }
        return Some((signed(0.0), i + 1)); // "0x" without digits is the number 0
    }
    let start = i;
    while at(i).is_ascii_digit() {
        i += 1;
    }
    let mut digits = i - start;
    if at(i) == b'.' {
        let mut k = i + 1;
        while at(k).is_ascii_digit() {
            k += 1;
        }
        digits += k - i - 1;
        if digits > 0 {
            i = k;
        }
    }
    if digits == 0 {
        return None;
    }
    if matches!(at(i), b'e' | b'E') {
        let mut k = i + 1;
        if matches!(at(k), b'+' | b'-') {
            k += 1;
        }
        if at(k).is_ascii_digit() {
            while at(k).is_ascii_digit() {
                k += 1;
            }
            i = k;
        }
    }
    let text = std::str::from_utf8(&s[start..i]).expect("only ASCII was accepted");
    Some((signed(text.parse().expect("the grammar is a subset of Rust's")), i))
}

/// The digits of a hexadecimal float after "0x", from byte `i`.
fn hex_float(s: &[u8], mut i: usize) -> Option<(f64, usize)> {
    let at = |i: usize| s.get(i).copied().unwrap_or(0);
    let (mut mantissa, mut exp, mut digits, mut point) = (0u64, 0i64, 0usize, false);
    loop {
        let c = at(i);
        if let Some(d) = (c as char).to_digit(16) {
            digits += 1;
            if mantissa >> 60 == 0 {
                mantissa = mantissa << 4 | u64::from(d);
                exp -= if point { 4 } else { 0 };
            } else {
                mantissa |= u64::from(d != 0); // sticky: only the rounding needs it
                exp += if point { 0 } else { 4 };
            }
        } else if c == b'.' && !point {
            point = true;
        } else {
            break;
        }
        i += 1;
    }
    if digits == 0 {
        return None;
    }
    if matches!(at(i), b'p' | b'P') {
        let mut k = i + 1;
        let negative = at(k) == b'-';
        if matches!(at(k), b'+' | b'-') {
            k += 1;
        }
        if at(k).is_ascii_digit() {
            let mut e = 0i64;
            while at(k).is_ascii_digit() {
                e = (e * 10 + i64::from(at(k) - b'0')).min(1 << 40);
                k += 1;
            }
            exp += if negative { -e } else { e };
            i = k;
        }
    }
    Some((scale2(mantissa as f64, exp), i))
}

/// v * 2^e, in steps that do not overflow on the way.
fn scale2(mut v: f64, e: i64) -> f64 {
    let mut e = e.clamp(-3000, 3000) as i32;
    while e != 0 && v != 0.0 && v.is_finite() {
        let step = e.clamp(-1000, 1000);
        v *= 2f64.powi(step);
        e -= step;
    }
    v
}

const PREFIXES: [(f64, &str); 9] =
    [(1e12, "T"), (1e9, "G"), (1e6, "M"), (1e3, "k"), (1.0, ""), (1e-3, "m"), (1e-6, "u"), (1e-9, "n"), (1e-12, "p")];

/// Engineering notation with `sig` significant digits: `fmt_si(2.4e6, "Hz", 6)` is "2.4 MHz".
pub fn fmt_si(v: f64, unit: &str, sig: i32) -> String {
    if !v.is_finite() {
        return "--".into();
    }
    let mag = v.abs();
    let (scale, sym) =
        if mag > 0.0 { *PREFIXES.iter().find(|p| mag >= p.0 * 0.9999999).unwrap_or(&PREFIXES[8]) } else { PREFIXES[4] };
    let num = if v == 0.0 {
        "0".to_string()
    } else {
        let x = v / scale;
        let decimals = (sig - 1 - x.abs().max(1e-300).log10().floor() as i32).max(0) as usize;
        let mut num = format!("{x:.decimals$}");
        num.truncate(63); // as the C++ buffer: a value under 1e-60 becomes "0"
        trim_fraction(&num).to_string()
    };
    format!("{num} {sym}{unit}").trim_end_matches(' ').to_string()
}

/// Reads "2.4M", "915 MHz", "10m", "1.5e-3", "250u". `None` for anything else.
pub fn parse_si(text: &[u8]) -> Option<f64> {
    let s = &text[..text.iter().position(|&c| c == 0).unwrap_or(text.len())];
    let (v, mut i) = strtod(s)?;
    while i < s.len() && is_space(s[i]) {
        i += 1;
    }
    let mut mult = match s.get(i) {
        Some(b'T') => 1e12,
        Some(b'G' | b'g') => 1e9,
        Some(b'M') => 1e6,
        Some(b'k' | b'K') => 1e3,
        Some(b'm') => 1e-3,
        Some(b'u') => 1e-6,
        Some(b'n') => 1e-9,
        Some(b'p') => 1e-12,
        _ => 1.0,
    };
    if mult != 1.0 {
        i += 1;
    } else if s[i..].starts_with("\u{b5}".as_bytes()) {
        mult = 1e-6; // the micro sign
        i += 2;
    }
    // A unit such as "Hz", "MS/s" or "dBFS" is fine; "12abc3", "1.5.2" or "4:3" is not.
    let unit_ok = s[i..].iter().all(|&c| c.is_ascii_alphabetic() || c == b'/' || c == b'%' || is_space(c));
    let out = v * mult;
    (unit_ok && out.is_finite()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_prefix_only() {
        assert_eq!(parse_si("10\u{b5}s".as_bytes()), Some(10.0 * 1e-6));
        assert_eq!(parse_si("10k\u{b5}".as_bytes()), None);
    }

    #[test]
    fn percent_g() {
        for (v, p, want) in [
            (0.1, 15, "0.1"),
            (915e6, 15, "915000000"),
            (1e21, 15, "1e+21"),
            (1e-5, 6, "1e-05"),
            (0.0001, 6, "0.0001"),
            (999999.5, 6, "1e+06"),
            (0.0, 15, "0"),
            (-0.0, 15, "-0"),
            (2.5, 1, "2"),
            (123456789.0, 9, "123456789"),
        ] {
            assert_eq!(fmt_g(v, p), want);
        }
    }

    #[test]
    fn strtod_prefixes() {
        assert_eq!(strtod(b" 1.5e3x"), Some((1500.0, 6)));
        assert_eq!(strtod(b"1e"), Some((1.0, 1)));
        assert_eq!(strtod(b".5"), Some((0.5, 2)));
        assert_eq!(strtod(b"5."), Some((5.0, 2)));
        assert_eq!(strtod(b"."), None);
        assert_eq!(strtod(b"-"), None);
        assert_eq!(strtod(b"0x1.8p1"), Some((3.0, 7)));
        assert_eq!(strtod(b"0xg"), Some((0.0, 1)));
        assert_eq!(strtod(b"-inf"), Some((f64::NEG_INFINITY, 4)));
        assert!(strtod(b"nan").unwrap().0.is_nan());
    }

    // The cases of siggen_check "SI numbers" (issue #46).
    #[test]
    fn si() {
        for (s, want) in [
            ("2.4M", 2.4e6),
            ("915 MHz", 915e6),
            ("10m", 10.0 * 1e-3),
            ("1.5e-3", 1.5e-3),
            ("250u", 250.0 * 1e-6),
            ("10\u{b5}s", 10.0 * 1e-6),
            ("2.4 MS/s", 2.4e6),
        ] {
            assert_eq!(parse_si(s.as_bytes()), Some(want), "{s}");
        }
        for s in ["", " ", "abc", "12abc3", "1.5.2", "4:3", "nan", "inf", "1e400"] {
            assert_eq!(parse_si(s.as_bytes()), None, "{s}");
        }
        assert_eq!(fmt_si(2.4e6, "Hz", 6), "2.4 MHz");
        assert_eq!(fmt_si(0.0, "Hz", 6), "0 Hz");
        assert_eq!(fmt_si(5e-7, "s", 6), "500 ns");
        assert_eq!(fmt_si(f64::NAN, "Hz", 6), "--");
    }
}
