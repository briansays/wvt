//! wvt's JSON module (issues #27, #48, #54).
//!
//! Not `serde_json`, because wvt depends on rules that it does not have: an
//! object keeps duplicate keys and their order, strings keep bytes that are
//! not UTF-8, a number is written with `%g` digits, and an error names the
//! line and column in wvt's words.
use crate::num::{fmt_g, strtod};
use bstr::{BStr, BString};

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Json {
    #[default]
    Null,
    Bool(bool),
    Number(f64),
    String(BString),
    Array(Vec<Json>),
    /// In file order.
    Object(Vec<(BString, Json)>),
}

const MAX_DEPTH: usize = 64;

impl Json {
    pub fn is_null(&self) -> bool {
        matches!(self, Json::Null)
    }
    pub fn is_object(&self) -> bool {
        matches!(self, Json::Object(_))
    }
    /// The first member with this key. `None` if it is missing or this is not an object.
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Json::Number(v) => Some(*v),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&BStr> {
        match self {
            Json::String(s) => Some(s.as_ref()),
            _ => None,
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }
    pub fn as_array(&self) -> Option<&[Json]> {
        match self {
            Json::Array(a) => Some(a),
            _ => None,
        }
    }
    /// A number member, or `def` when it is missing or of another type.
    pub fn number(&self, key: &str, def: f64) -> f64 {
        self.get(key).and_then(Json::as_f64).unwrap_or(def)
    }
    /// A text member, or empty when it is missing or of another type.
    pub fn string(&self, key: &str) -> BString {
        self.get(key).and_then(Json::as_str).unwrap_or_default().into()
    }
    pub fn boolean(&self, key: &str, def: bool) -> bool {
        self.get(key).and_then(Json::as_bool).unwrap_or(def)
    }
    /// A whole-number member in [lo, hi], or `def` when it is missing. `None`
    /// if the member is there but is not such a number.
    pub fn integer(&self, key: &str, lo: i64, hi: i64, def: i64) -> Option<i64> {
        match self.get(key) {
            None => Some(def),
            Some(Json::Number(v)) if *v == v.floor() && *v >= lo as f64 && *v <= hi as f64 => Some(*v as i64),
            Some(_) => None,
        }
    }
}

/// Parses the whole text. The error says what and where ("... at line 1:5").
pub fn parse(text: &[u8]) -> Result<Json, String> {
    let mut p = Parser { t: text, i: 0 };
    let v = p.value(0)?;
    p.ws();
    if p.i != text.len() {
        return Err(p.fail("extra text after the value"));
    }
    Ok(v)
}

struct Parser<'a> {
    t: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn fail(&self, what: &str) -> String {
        let before = &self.t[..self.i.min(self.t.len())];
        let line = 1 + before.iter().filter(|&&c| c == b'\n').count();
        let col = 1 + before.iter().rev().take_while(|&&c| c != b'\n').count();
        format!("{what} at line {line}:{col}")
    }
    fn peek(&self) -> Option<u8> {
        self.t.get(self.i).copied()
    }
    fn eat(&mut self, c: u8) -> bool {
        let hit = self.peek() == Some(c);
        self.i += usize::from(hit);
        hit
    }
    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }
    fn word(&mut self, w: &[u8]) -> bool {
        let hit = self.t[self.i..].starts_with(w);
        self.i += if hit { w.len() } else { 0 };
        hit
    }
    fn digits(&mut self) -> bool {
        let start = self.i;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.i += 1;
        }
        self.i > start
    }
    fn hex4(&mut self) -> Result<u32, String> {
        const BAD: &str = "bad \\u escape";
        if self.i + 4 > self.t.len() {
            return Err(self.fail(BAD));
        }
        let mut v = 0;
        for _ in 0..4 {
            let c = self.t[self.i];
            self.i += 1;
            v = v << 4 | (c as char).to_digit(16).ok_or_else(|| self.fail(BAD))?;
        }
        Ok(v)
    }
    /// After "\u". A surrogate is valid only as a high-low pair (issue #48).
    fn unicode_escape(&mut self) -> Result<char, String> {
        let mut cp = self.hex4()?;
        if (0xdc00..0xe000).contains(&cp) {
            return Err(self.fail("lone low surrogate in \\u escape"));
        }
        if (0xd800..0xdc00).contains(&cp) {
            if !self.word(b"\\u") {
                return Err(self.fail("lone high surrogate in \\u escape"));
            }
            let lo = self.hex4()?;
            if !(0xdc00..0xe000).contains(&lo) {
                return Err(self.fail("high surrogate without a low surrogate in \\u escape"));
            }
            cp = 0x10000 + ((cp - 0xd800) << 10) + (lo - 0xdc00);
        }
        Ok(char::from_u32(cp).expect("surrogates were handled above"))
    }
    fn string(&mut self) -> Result<BString, String> {
        self.i += 1; // the opening quote
        let mut o = Vec::new();
        while let Some(c) = self.peek() {
            self.i += 1;
            match c {
                b'"' => return Ok(o.into()),
                0..=0x1f => return Err(self.fail("control character in a string")),
                b'\\' => {
                    let Some(e) = self.peek() else { break };
                    self.i += 1;
                    match e {
                        b'"' | b'\\' | b'/' => o.push(e),
                        b'b' => o.push(8),
                        b'f' => o.push(12),
                        b'n' => o.push(b'\n'),
                        b'r' => o.push(b'\r'),
                        b't' => o.push(b'\t'),
                        b'u' => {
                            let ch = self.unicode_escape()?;
                            o.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                        }
                        _ => return Err(self.fail("bad escape")),
                    }
                }
                _ => o.push(c),
            }
        }
        Err(self.fail("unterminated string"))
    }
    fn number(&mut self) -> Result<Json, String> {
        // The JSON grammar first: strtod also takes "inf", "nan" and hex (issue #48).
        let start = self.i;
        self.eat(b'-');
        if !self.eat(b'0') && !self.digits() {
            return Err(self.fail("bad number"));
        }
        if self.eat(b'.') && !self.digits() {
            return Err(self.fail("bad number"));
        }
        if self.eat(b'e') || self.eat(b'E') {
            if !self.eat(b'+') {
                self.eat(b'-');
            }
            if !self.digits() {
                return Err(self.fail("bad number"));
            }
        }
        match strtod(&self.t[start..self.i]) {
            Some((v, _)) if v.is_finite() => Ok(Json::Number(v)),
            _ => Err(self.fail("number out of range")),
        }
    }
    fn value(&mut self, depth: usize) -> Result<Json, String> {
        if depth > MAX_DEPTH {
            return Err(self.fail("nested too deeply"));
        }
        self.ws();
        let Some(c) = self.peek() else { return Err(self.fail("unexpected end")) };
        match c {
            b'{' => {
                self.i += 1;
                let mut obj = Vec::new();
                self.ws();
                if self.eat(b'}') {
                    return Ok(Json::Object(obj));
                }
                loop {
                    self.ws();
                    if self.peek() != Some(b'"') {
                        return Err(self.fail("expected a key"));
                    }
                    let key = self.string()?;
                    self.ws();
                    if !self.eat(b':') {
                        return Err(self.fail("expected ':'"));
                    }
                    obj.push((key, self.value(depth + 1)?));
                    self.ws();
                    if self.eat(b',') {
                        continue;
                    }
                    if self.eat(b'}') {
                        return Ok(Json::Object(obj));
                    }
                    return Err(self.fail("expected ',' or '}'"));
                }
            }
            b'[' => {
                self.i += 1;
                let mut arr = Vec::new();
                self.ws();
                if self.eat(b']') {
                    return Ok(Json::Array(arr));
                }
                loop {
                    arr.push(self.value(depth + 1)?);
                    self.ws();
                    if self.eat(b',') {
                        continue;
                    }
                    if self.eat(b']') {
                        return Ok(Json::Array(arr));
                    }
                    return Err(self.fail("expected ',' or ']'"));
                }
            }
            b'"' => self.string().map(Json::String),
            b't' if self.word(b"true") => Ok(Json::Bool(true)),
            b'f' if self.word(b"false") => Ok(Json::Bool(false)),
            b'n' if self.word(b"null") => Ok(Json::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err(self.fail("unexpected character")),
        }
    }
}

/// Appends a JSON string literal, quotes included.
pub fn quote_into(s: impl AsRef<[u8]>, out: &mut Vec<u8>) {
    out.push(b'"');
    for &c in s.as_ref() {
        match c {
            b'"' | b'\\' => out.extend_from_slice(&[b'\\', c]),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\t' => out.extend_from_slice(b"\\t"),
            0..=0x1f => out.extend_from_slice(format!("\\u{c:04x}").as_bytes()),
            _ => out.push(c),
        }
    }
    out.push(b'"');
}

/// A JSON string literal, quotes included.
pub fn quote(s: impl AsRef<[u8]>) -> BString {
    let mut out = Vec::new();
    quote_into(s, &mut out);
    out.into()
}

/// A JSON number: the fewest `%g` digits (15 to 17) that read back as the
/// same double ("915000000", not "9.15e+08"). NaN and infinity are "null".
pub fn number(v: f64) -> String {
    if !v.is_finite() {
        return "null".into();
    }
    (15..17).map(|p| fmt_g(v, p)).find(|s| s.parse() == Ok(v)).unwrap_or_else(|| fmt_g(v, 17))
}

/// `v` as compact JSON on one line: `{"a": 1, "b": [true, null]}`.
pub fn write_into(v: &Json, out: &mut Vec<u8>) {
    match v {
        Json::Null => out.extend_from_slice(b"null"),
        Json::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Json::Number(n) => out.extend_from_slice(number(*n).as_bytes()),
        Json::String(s) => quote_into(s, out),
        Json::Array(a) => {
            out.push(b'[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.extend_from_slice(b", ");
                }
                write_into(x, out);
            }
            out.push(b']');
        }
        Json::Object(o) => {
            out.push(b'{');
            for (i, (k, x)) in o.iter().enumerate() {
                if i > 0 {
                    out.extend_from_slice(b", ");
                }
                quote_into(k, out);
                out.extend_from_slice(b": ");
                write_into(x, out);
            }
            out.push(b'}');
        }
    }
}

pub fn write(v: &Json) -> BString {
    let mut out = Vec::new();
    write_into(v, &mut out);
    out.into()
}

/// `v` as JSON: objects and arrays down to `depth` levels with one member or
/// item on each line, deeper ones on one line (as wvt writes SigMF metadata).
pub fn write_indented(v: &Json, depth: usize, indent: usize, out: &mut Vec<u8>) {
    let n = match v {
        Json::Object(o) => o.len(),
        Json::Array(a) => a.len(),
        _ => 0,
    };
    if depth == 0 || n == 0 {
        return write_into(v, out);
    }
    let pad = |out: &mut Vec<u8>, n: usize| out.resize(out.len() + n, b' ');
    let end = |out: &mut Vec<u8>, i: usize| out.extend_from_slice(if i + 1 < n { b",\n" } else { b"\n" });
    match v {
        Json::Object(o) => {
            out.extend_from_slice(b"{\n");
            for (i, (k, x)) in o.iter().enumerate() {
                pad(out, indent + 2);
                quote_into(k, out);
                out.extend_from_slice(b": ");
                write_indented(x, depth - 1, indent + 2, out);
                end(out, i);
            }
            pad(out, indent);
            out.push(b'}');
        }
        Json::Array(a) => {
            out.extend_from_slice(b"[\n");
            for (i, x) in a.iter().enumerate() {
                pad(out, indent + 2);
                write_indented(x, depth - 1, indent + 2, out);
                end(out, i);
            }
            pad(out, indent);
            out.push(b']');
        }
        _ => unreachable!("only containers have items"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The JSON cases of siggen_check.
    #[test]
    fn reads() {
        let v = parse(br#"{"a": [1, -2.5e3, true, null, {"b": "x\"y\\z\n\u00e9"}], "c": {}, "d": []}"#).unwrap();
        let a = v.get("a").unwrap().as_array().unwrap();
        assert_eq!(a.len(), 5);
        assert_eq!(a[1], Json::Number(-2500.0));
        assert_eq!(a[2], Json::Bool(true));
        assert!(a[3].is_null());
        assert_eq!(a[4].string("b"), "x\"y\\z\n\u{e9}");
        assert!(v.get("c").is_some() && v.get("d").is_some());
        assert!(parse(b"{\"a\": [1, 2}").unwrap_err().contains("line 1"));
        assert_eq!(quote("a\"b\\c\n"), "\"a\\\"b\\\\c\\n\"");
        assert_eq!(parse(br#"["\ud83d\ude00"]"#).unwrap().as_array().unwrap()[0].as_str().unwrap(), "\u{1f600}");
        let v = parse(b"[0, -0.5, 1e3, 2.5E-2, -12e+1]").unwrap();
        let n: Vec<f64> = v.as_array().unwrap().iter().filter_map(Json::as_f64).collect();
        assert_eq!(n, [0.0, -0.5, 1000.0, 0.025, -120.0]);
    }

    #[test]
    fn strict() {
        for s in [
            r#"["\ud83d"]"#,
            r#"["\ude00"]"#,
            r#"["\ud83dx"]"#,
            r#"["\ud83d\u0041"]"#,
            "[\"a\tb\"]",
            "[-inf]",
            "[nan]",
            "[0x10]",
            "[+1]",
            "[.5]",
            "[1.]",
            "[01]",
            "[1e]",
            "[-]",
            "[1e999]",
            "",
            "[1] 2",
        ] {
            assert!(parse(s.as_bytes()).is_err(), "{s}");
        }
        let deep = |n: usize| [vec![b'['; n], vec![b']'; n]].concat();
        assert!(parse(&deep(65)).is_ok());
        assert!(parse(&deep(66)).unwrap_err().starts_with("nested too deeply"));
    }

    #[test]
    fn keeps_what_it_read() {
        // Duplicate keys, the order, and bytes that are not UTF-8.
        let text = b"{\"z\": 1, \"a\": \"caf\xe9\", \"z\": [true, {}]}";
        assert_eq!(write(&parse(text).unwrap()), &text[..]);
    }

    #[test]
    fn numbers() {
        for (v, want) in [
            (0.1, "0.1"),
            (915e6, "915000000"),
            (1e21, "1e+21"),
            (f64::NAN, "null"),
            (0.1 + 0.2, "0.30000000000000004"),
        ] {
            assert_eq!(number(v), want);
        }
    }

    #[test]
    fn whole_numbers() {
        let v = parse(br#"{"a": 1.5, "b": 1e30, "c": 7, "d": "7"}"#).unwrap();
        assert_eq!(v.integer("a", 0, 10, 0), None);
        assert_eq!(v.integer("b", 0, 10, 0), None);
        assert_eq!(v.integer("c", 0, 10, 0), Some(7));
        assert_eq!(v.integer("d", 0, 10, 0), None);
        assert_eq!(v.integer("e", 0, 10, 3), Some(3));
    }
}
