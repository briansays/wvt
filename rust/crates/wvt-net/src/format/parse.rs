//! The parser of the format files.
use std::collections::HashSet;

use bstr::{BStr, BString, ByteSlice};
use wvt_common::num::is_space;
use wvt_common::os;
use wvt_io::format::SampleFormat;

use super::header::{HeaderField, HeaderLayout, HeaderMatch, Number};
use super::proto::{
    number, path_text, MatchValue, ProtoField, ProtoLayout, ProtoMatch, ProtoType, Samples, SchemaName,
};
use super::samples::SampleLayout;
use super::schema::{enum_value, FieldKind, Schema, SchemaField};
use super::{Encoding, Fixed, SocketType, StreamFormat};
use crate::pb;

const MAX_HEADER_BYTES: u64 = 65536;
const MIN_MAX_BYTES: u64 = 64;
const MAX_MAX_BYTES: u64 = 64 << 20;
const MAX_FRAME: u64 = 16;
/// ZMQ_GROUP_MAX_LENGTH in libzmq 4.3.5.
const MAX_GROUP: usize = 255;
/// Field numbers in one path.
const MAX_PROTO_PATH: usize = 16;
const MAX_PROTO_MATCHES: usize = 32;

type Res<T = ()> = Result<T, String>;

fn trim(s: &[u8]) -> &[u8] {
    s.trim_with(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
}
/// "text" -> text; `None` if it is not in quotes.
fn quoted(s: &[u8]) -> Option<&[u8]> {
    s.strip_prefix(b"\"")?.strip_suffix(b"\"")
}
/// The line without its comment: "#" or ";" at the start or after a space, not in quotes.
fn strip_comment(line: &[u8]) -> &[u8] {
    let mut in_quotes = false;
    for (i, &c) in line.iter().enumerate() {
        match c {
            b'"' => in_quotes = !in_quotes,
            b'#' | b';' if !in_quotes && (i == 0 || is_space(line[i - 1])) => return &line[..i],
            _ => {}
        }
    }
    line
}
/// How many characters to add, remove or change.
fn distance(a: &[u8], b: &[u8]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = (cur + 1).min(row[j] + 1).min(prev + usize::from(x != y));
            prev = cur;
        }
    }
    row[b.len()]
}
/// A whole number without a sign: decimal, 0x hex, or octal after a 0.
pub(super) fn whole(s: &[u8]) -> Option<u64> {
    let (digits, radix) = match s {
        [b'0', b'x' | b'X', hex @ ..] => (hex, 16),
        [b'0', _, ..] => (&s[1..], 8),
        _ => (s, 10),
    };
    let digits = digits.to_str().ok().filter(|d| !d.starts_with('+'))?;
    u64::from_str_radix(digits, radix).ok()
}
fn text(s: &[u8]) -> String {
    s.to_str_lossy().into()
}

/// What a `[protobuf]` field is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Number,
    Counter,
    /// i and q.
    Array,
    /// Samples, which may also be bytes.
    Samples,
}
/// A `[protobuf]` key: read at the end, after proto and message.
struct Pending {
    key: String,
    value: BString,
    line: usize,
}
#[derive(Default)]
struct ProtoFields {
    fc: Option<ProtoField>,
    rate: Option<ProtoField>,
    gain: Option<ProtoField>,
    time_ns: Option<ProtoField>,
    index: Option<ProtoField>,
    seq: Option<ProtoField>,
    samples: Option<ProtoField>,
    i: Option<ProtoField>,
    q: Option<ProtoField>,
    matches: Vec<ProtoMatch>,
}

pub(super) struct Parser<'a> {
    file: String,
    path: &'a [u8],
    /// `[format]` name, also of a file with an error.
    pub name: String,
    pub warnings: Vec<String>,
    line: usize,
    section: String,
    /// The key of this line, as in the file.
    key: BString,
    seen: HashSet<String>,
    description: String,
    protobuf: bool,
    socket: Option<SocketType>,
    tcp: Option<bool>,
    bind: Option<bool>,
    address: String,
    topic: Option<BString>,
    group: Option<BString>,
    frame: Option<usize>,
    max_bytes: usize,
    header_keys: bool,
    header: HeaderLayout,
    fmt: Option<SampleFormat>,
    big_endian: Option<bool>,
    swap_iq: Option<bool>,
    fixed: Fixed,
    fixed_rate: bool,
    proto_keys: bool,
    pending: Vec<Pending>,
    proto_file: Option<(BString, usize)>,
    proto_message: Option<(String, usize)>,
}

impl<'a> Parser<'a> {
    pub fn new(file: String, path: &'a [u8]) -> Self {
        Parser {
            file,
            path,
            name: String::new(),
            warnings: Vec::new(),
            line: 0,
            section: String::new(),
            key: BString::default(),
            seen: HashSet::new(),
            description: String::new(),
            protobuf: false,
            socket: None,
            tcp: None,
            bind: None,
            address: String::new(),
            topic: None,
            group: None,
            frame: None,
            max_bytes: 1 << 20,
            header_keys: false,
            header: HeaderLayout::default(),
            fmt: None,
            big_endian: None,
            swap_iq: None,
            fixed: Fixed::default(),
            fixed_rate: false,
            proto_keys: false,
            pending: Vec::new(),
            proto_file: None,
            proto_message: None,
        }
    }

    fn at_line(&self, e: &str) -> String {
        format!("{}:{}: {e}", self.file, self.line)
    }
    fn warn(&mut self, m: &str) {
        self.warnings.push(self.at_line(m));
    }
    fn warn_file(&mut self, m: &str) {
        self.warnings.push(format!("{}: {m}", self.file));
    }
    fn unknown_key(&mut self, key: &str, known: &[&str]) {
        let near = known.iter().map(|k| (distance(&self.key, k.as_bytes()), k)).filter(|(d, _)| *d < 3);
        let hint = near.min_by_key(|(d, _)| *d).map(|(_, k)| format!(" (did you mean '{k}'?)"));
        self.warn(&format!("unknown key '{key}' in [{}]{}", self.section, hint.unwrap_or_default()));
    }

    /// The format, without its name, id and path.
    pub fn run(&mut self, content: &[u8]) -> Res<StreamFormat> {
        for (k, line) in content.lines().enumerate() {
            self.line = k + 1;
            self.line(line).map_err(|e| self.at_line(&e))?;
        }
        let encoding = self.finish()?;
        let socket = self.socket.unwrap_or_default();
        Ok(StreamFormat {
            id: String::new(),
            name: String::new(),
            description: std::mem::take(&mut self.description),
            path: BString::default(),
            encoding,
            socket,
            bind: self.bind.unwrap_or(socket == SocketType::Dish),
            address: std::mem::take(&mut self.address),
            topic: self.topic.take().unwrap_or_default(),
            group: self.group.take().unwrap_or_else(|| crate::wire::GROUP.into()),
            frame: self.frame,
            max_bytes: self.max_bytes,
            samples: self.layout(),
            fixed: self.fixed,
        })
    }
    fn layout(&self) -> SampleLayout {
        SampleLayout {
            fmt: self.fmt.unwrap_or_default(),
            big_endian: self.big_endian.unwrap_or(false),
            swap_iq: self.swap_iq.unwrap_or(false),
        }
    }

    fn line(&mut self, line: &[u8]) -> Res {
        let l = trim(strip_comment(line));
        if l.is_empty() {
            return Ok(());
        }
        if let Some(rest) = l.strip_prefix(b"[") {
            let name = rest.strip_suffix(b"]").ok_or("a section is [name]")?;
            self.section = text(trim(name)).to_ascii_lowercase();
            let known = ["format", "socket", "header", "samples", "stream", "protobuf"];
            if !known.contains(&self.section.as_str()) {
                self.warn(&format!(
                    "unknown section [{}] (format, socket, header, protobuf, samples, stream); its keys are ignored",
                    self.section
                ));
            }
            return Ok(());
        }
        let (key, value) = l.split_once_str("=").ok_or_else(|| format!("not 'key = value': {}", BStr::new(l)))?;
        self.key = trim(key).to_ascii_lowercase().into();
        let key = text(&self.key);
        if self.section.is_empty() {
            return Err(format!("'{key}' is before the first [section]"));
        }
        let raw = trim(value);
        let v = quoted(raw).unwrap_or(raw);
        if !self.seen.insert(format!("{}.{key}", self.section)) && !key.starts_with("match.") {
            self.warn(&format!("{key} is set twice in [{}]; the last value is used", self.section));
        }
        match self.section.as_str() {
            "format" => self.format_key(&key, v),
            "socket" => self.socket_key(&key, v),
            "header" => self.header_key(&key, v, raw),
            "samples" => self.samples_key(&key, v),
            "protobuf" => self.protobuf_key(key, v, raw),
            "stream" => self.stream_key(&key, v),
            _ => Ok(()), // reported with the section
        }
    }

    fn format_key(&mut self, key: &str, v: &[u8]) -> Res {
        match key {
            "name" => self.name = text(v),
            "description" => self.description = text(v),
            "encoding" => {
                self.protobuf = choice(key, v, &[("binary", false), ("protobuf", true)], "binary or protobuf")?
            }
            _ => self.unknown_key(key, &["name", "description", "encoding"]),
        }
        Ok(())
    }

    fn socket_key(&mut self, key: &str, v: &[u8]) -> Res {
        match key {
            "type" => {
                let types = [("dish", SocketType::Dish), ("sub", SocketType::Sub), ("pull", SocketType::Pull)];
                self.socket = Some(choice(key, v, &types, "dish, sub or pull")?);
            }
            "transport" => self.tcp = Some(choice(key, v, &[("tcp", true), ("udp", false)], "tcp or udp")?),
            "mode" => self.bind = Some(choice(key, v, &[("bind", true), ("connect", false)], "bind or connect")?),
            "address" => self.address = text(v),
            "topic" => self.topic = Some(v.into()),
            "group" => {
                if v.is_empty() || v.len() > MAX_GROUP {
                    return Err("group: 1 to 255 characters".into());
                }
                self.group = Some(v.into());
            }
            "frames" => {
                self.frame = match v.eq_ignore_ascii_case(b"last") {
                    true => None,
                    false => Some(
                        in_range(v, 1, MAX_FRAME)
                            .ok_or_else(|| format!("frames: 'last' or a number from 1 to {MAX_FRAME}"))?,
                    ),
                }
            }
            "max_bytes" => {
                self.max_bytes = in_range(v, MIN_MAX_BYTES, MAX_MAX_BYTES)
                    .ok_or_else(|| format!("max_bytes: a number from {MIN_MAX_BYTES} to {MAX_MAX_BYTES}"))?;
            }
            _ => self
                .unknown_key(key, &["type", "transport", "mode", "address", "topic", "group", "frames", "max_bytes"]),
        }
        Ok(())
    }

    fn header_key(&mut self, key: &str, v: &[u8], raw: &[u8]) -> Res {
        self.header_keys = true;
        if let Some(name) = key.strip_prefix("match.") {
            let m = header_match(key, name, raw)?;
            if self.header.matches.iter().any(|x| x.name == m.name) {
                return Err(format!("{key} is set twice"));
            }
            self.header.matches.push(m);
            return Ok(());
        }
        let h = &mut self.header;
        let (slot, scaled) = match key {
            "bytes" => {
                h.bytes = in_range(v, 0, MAX_HEADER_BYTES)
                    .ok_or_else(|| format!("bytes: a number from 0 to {MAX_HEADER_BYTES}"))?;
                return Ok(());
            }
            "fc" => (&mut h.fc, true),
            "rate" => (&mut h.rate, true),
            "gain" => (&mut h.gain, true),
            "time_ns" => (&mut h.time_ns, true),
            "index" => (&mut h.index, false),
            "seq" => (&mut h.seq, false),
            "count" => (&mut h.count, false),
            _ => {
                self.unknown_key(key, &["bytes", "fc", "rate", "gain", "time_ns", "index", "seq", "count"]);
                return Ok(());
            }
        };
        *slot = Some(header_field(key, v, scaled)?);
        Ok(())
    }

    fn samples_key(&mut self, key: &str, v: &[u8]) -> Res {
        match key {
            "format" => {
                let formats = [
                    ("cu8", SampleFormat::Cu8),
                    ("ci8", SampleFormat::Ci8),
                    ("ci16", SampleFormat::Ci16),
                    ("ci32", SampleFormat::Ci32),
                    ("cf32", SampleFormat::Cf32),
                    ("cf64", SampleFormat::Cf64),
                ];
                self.fmt = Some(choice(key, v, &formats, "cu8, ci8, ci16, ci32, cf32 or cf64")?);
            }
            "endian" => self.big_endian = Some(choice(key, v, &[("little", false), ("big", true)], "little or big")?),
            "order" => self.swap_iq = Some(choice(key, v, &[("iq", false), ("qi", true)], "iq or qi")?),
            _ => self.unknown_key(key, &["format", "endian", "order"]),
        }
        Ok(())
    }

    fn stream_key(&mut self, key: &str, v: &[u8]) -> Res {
        if !matches!(key, "rate" | "fc" | "gain") {
            self.unknown_key(key, &["rate", "fc", "gain"]);
            return Ok(());
        }
        let d =
            number(v).ok_or_else(|| format!("{key}: '{}' is not a number (write 2.4e6, not 2.4M)", BStr::new(v)))?;
        match key {
            "rate" if !(d > 0.0 && d <= 1e10) => return Err("rate: from 0 to 1e10 S/s".into()),
            "rate" => (self.fixed.rate, self.fixed_rate) = (d, true),
            "fc" if !(0.0..=1e12).contains(&d) => return Err("fc: from 0 to 1e12 Hz".into()),
            "fc" => self.fixed.fc = d,
            _ if d.abs() > 1000.0 => return Err("gain: from -1000 to 1000 dB".into()),
            _ => self.fixed.gain = d,
        }
        Ok(())
    }

    fn protobuf_key(&mut self, key: String, v: &[u8], raw: &[u8]) -> Res {
        self.proto_keys = true;
        match key.as_str() {
            "proto" if v.is_empty() => return Err("proto: the .proto file is missing".into()),
            "proto" => self.proto_file = Some((v.into(), self.line)),
            "message" => self.proto_message = Some((text(v), self.line)),
            "count" => self.warn("count is not used: the length of the samples field gives the count"),
            "fc" | "rate" | "gain" | "time_ns" | "index" | "seq" | "samples" | "i" | "q" => {
                self.pending.push(Pending { key, value: v.into(), line: self.line });
            }
            k if k.starts_with("match.") => {
                self.pending.push(Pending { key, value: raw.into(), line: self.line });
            }
            _ => self.unknown_key(
                &key,
                &["proto", "message", "fc", "rate", "gain", "time_ns", "index", "seq", "samples", "i", "q"],
            ),
        }
        Ok(())
    }

    /// The checks that need the whole file.
    fn finish(&mut self) -> Res<Encoding> {
        let in_file = |file: &str, m: &str| format!("{file}: {m}");
        let file = self.file.clone();
        let fail = |m: &str| Err(in_file(&file, m));
        let Some(socket) = self.socket else {
            return fail("[socket] type is missing (dish, sub or pull)");
        };
        let dish = socket == SocketType::Dish;
        if dish && self.tcp == Some(true) {
            return fail("type = dish works only with transport = udp");
        }
        if !dish && self.tcp == Some(false) {
            return fail("transport = udp works only with type = dish (libzmq sends sub and pull on tcp)");
        }
        if dish && self.bind == Some(false) {
            return fail("type = dish receives with mode = bind");
        }
        if self.topic.is_some() && socket != SocketType::Sub {
            self.warn_file("topic is used only with type = sub");
        }
        if self.group.is_some() && !dish {
            self.warn_file("group is used only with type = dish");
        }
        if self.protobuf {
            let (schema, fields) = self.read_pending()?;
            return self
                .finish_protobuf(schema, fields)
                .map(|l| Encoding::Protobuf(l.into()))
                .map_err(|e| in_file(&file, &e));
        }
        if self.proto_keys {
            return fail("[protobuf] is used only with encoding = protobuf in [format]");
        }
        if self.fmt.is_none() {
            return fail("[samples] format is missing");
        }
        let h = std::mem::take(&mut self.header);
        if h.rate.is_none() && !self.fixed_rate {
            return fail("the sample rate is missing: set rate in [header] or in [stream]");
        }
        if h.index.is_some() && h.seq.is_some() {
            return fail("set index or seq in [header], not both");
        }
        if h.bytes >= self.max_bytes {
            return fail("[header] bytes must be less than max_bytes");
        }
        let outside = |what: &str| fail(&format!("{what} is outside the header ([header] bytes = {})", h.bytes));
        for (name, f) in h.fields() {
            let end = f.offset + f.ty.bytes();
            if end > h.bytes {
                return outside(&format!("{name} (bytes {} to {})", f.offset, end - 1));
            }
        }
        if let Some(m) = h.matches.iter().find(|m| m.offset + m.bytes.len() > h.bytes) {
            return outside(&format!("match.{}", m.name));
        }
        Ok(Encoding::Binary(h))
    }

    /// Reads the .proto file (proto = FILE), then the `[protobuf]` keys.
    fn read_pending(&mut self) -> Res<(Option<SchemaName>, ProtoFields)> {
        let message = self.proto_message.take().filter(|m| !m.0.is_empty());
        let mut schema = None;
        if let Some((file, line)) = self.proto_file.take() {
            self.line = line;
            let mut path = file.clone();
            let dir = os::dir_part(self.path);
            if !os::is_absolute(&path) && !dir.is_empty() {
                path = os::join(dir, &path);
            }
            let message = message.map(|m| m.0).unwrap_or_default();
            let s = Schema::load(&path, &message).map_err(|e| self.at_line(&format!("proto: {e}")))?;
            schema = Some((SchemaName { file: text(&file), message: s.message_name().into() }, s));
        } else if let Some((_, line)) = message {
            self.line = line;
            return Err(self.at_line("message needs proto = FILE (the .proto file)"));
        }
        let (name, schema) = schema.unzip();
        let reader = ProtoReader { schema };
        let mut out = ProtoFields::default();
        for p in std::mem::take(&mut self.pending) {
            self.line = p.line;
            reader.key(&p.key, &p.value, &mut out).map_err(|e| self.at_line(&e))?;
        }
        Ok((name, out))
    }

    fn finish_protobuf(&mut self, schema: Option<SchemaName>, f: ProtoFields) -> Res<ProtoLayout> {
        let fail = |m: &str| Err(m.to_string());
        if self.header_keys {
            return fail("[header] is for encoding = binary; a protobuf format uses [protobuf]");
        }
        let samples = match (f.samples, f.i, f.q) {
            (Some(_), i, q) if i.is_some() || q.is_some() => {
                return fail("set samples, or i and q, in [protobuf], not both");
            }
            (Some(s), ..) => Samples::Interleaved(s),
            (None, Some(i), Some(q)) if i.ty != q.ty => return fail("i and q must have the same type"),
            (None, Some(i), Some(q)) => Samples::Split { i, q },
            _ => {
                return fail("the samples are missing: set samples (I and Q in one field), or i and q, in [protobuf]");
            }
        };
        let ty = samples.ty();
        let name = ty.name();
        if ty == ProtoType::Bytes {
            if self.fmt.is_none() {
                return fail("[samples] format is missing (samples is bytes: [samples] gives their layout)");
            }
        } else if ty.is_float() {
            if !matches!(self.fmt, None | Some(SampleFormat::Cf32 | SampleFormat::Cf64)) {
                self.warn_file(&format!("[samples] format is not used: the samples are {name}"));
            }
            self.fmt = Some(if ty == ProtoType::Float { SampleFormat::Cf32 } else { SampleFormat::Cf64 });
        } else {
            let fmt = *self.fmt.get_or_insert(SampleFormat::Ci16);
            if matches!(fmt, SampleFormat::Cf32 | SampleFormat::Cf64) {
                return Err(format!("[samples] format: {name} samples are values of cu8, ci8, ci16 or ci32"));
            }
            if !ty.is_signed() && fmt != SampleFormat::Cu8 {
                return Err(format!("{name} has no negative values: use a signed type (sint32), or format = cu8"));
            }
        }
        if ty != ProtoType::Bytes && self.big_endian.take().is_some() {
            self.warn_file("[samples] endian is not used: protobuf numbers are little endian");
        }
        if matches!(samples, Samples::Split { .. }) && self.swap_iq.take().is_some() {
            self.warn_file("[samples] order is not used with i and q");
        }
        if f.rate.is_none() && !self.fixed_rate {
            return fail("the sample rate is missing: set rate in [protobuf] or in [stream]");
        }
        if f.index.is_some() && f.seq.is_some() {
            return fail("set index or seq in [protobuf], not both");
        }

        // Each field once; only a "present" match may hold other fields.
        let mut uses: Vec<(String, &[u32], bool)> = Vec::new();
        let one = [
            ("fc", &f.fc),
            ("rate", &f.rate),
            ("gain", &f.gain),
            ("time_ns", &f.time_ns),
            ("index", &f.index),
            ("seq", &f.seq),
        ];
        uses.extend(one.iter().filter_map(|(n, f)| Some((n.to_string(), &f.as_ref()?.path[..], false))));
        match &samples {
            Samples::Interleaved(s) => uses.push(("samples".into(), &s.path, false)),
            Samples::Split { i, q } => {
                uses.extend([("i".into(), &i.path[..], false), ("q".into(), &q.path[..], false)]);
            }
        }
        for m in &f.matches {
            uses.push((format!("match.{}", m.name), &m.path, m.value == MatchValue::Present));
        }
        for (a, (name_a, pa, present)) in uses.iter().enumerate() {
            for (b, (name_b, pb, _)) in uses.iter().enumerate() {
                if a < b && pa == pb {
                    return Err(format!("{name_a} and {name_b} are both field {}", path_text(pa)));
                }
                if pa.len() < pb.len() && pb.starts_with(pa) && !present {
                    return Err(format!(
                        "{name_b} (field {}) is inside {name_a} (field {}), which is not a sub-message",
                        path_text(pb),
                        path_text(pa)
                    ));
                }
            }
        }
        Ok(ProtoLayout {
            schema,
            matches: f.matches,
            fc: f.fc,
            rate: f.rate,
            gain: f.gain,
            time_ns: f.time_ns,
            index: f.index,
            seq: f.seq,
            samples,
        })
    }
}

/// One of the known words, in any case.
fn choice<T: Copy>(key: &str, v: &[u8], known: &[(&str, T)], names: &str) -> Res<T> {
    let found = known.iter().find(|k| v.eq_ignore_ascii_case(k.0.as_bytes()));
    found.map(|k| k.1).ok_or_else(|| format!("{key}: '{}' is not {names}", BStr::new(v)))
}
fn in_range(v: &[u8], lo: u64, hi: u64) -> Option<usize> {
    whole(v).filter(|n| (lo..=hi).contains(n)).map(|n| n as usize)
}
fn offset(s: &[u8]) -> Res<usize> {
    in_range(trim(s), 0, MAX_HEADER_BYTES - 1).ok_or_else(|| format!("bad offset '{}'", BStr::new(trim(s))))
}
/// "VALUE \[* SCALE\]": the value and the scale.
fn split_scale<'v>(key: &str, v: &'v [u8], allowed: bool) -> Res<(&'v [u8], f64)> {
    let Some((v, scale)) = v.split_once_str("*") else { return Ok((v, 1.0)) };
    if !allowed {
        return Err(format!("{key}: a scale is allowed only for fc, rate, gain and time_ns"));
    }
    let scale = trim(scale);
    let bad = || format!("{key}: bad scale '{}'", BStr::new(scale));
    Ok((v, number(scale).filter(|s| *s != 0.0).ok_or_else(bad)?))
}
fn number_type(s: &[u8]) -> Option<(Number, bool)> {
    Number::parse(trim(s).to_str().ok()?)
}

/// "TYPE @ OFFSET \[* SCALE\]"
fn header_field(key: &str, v: &[u8], scaled: bool) -> Res<HeaderField> {
    let (ty, rest) = v.split_once_str("@").ok_or_else(|| format!("{key}: write TYPE @ OFFSET, e.g. u32le @ 8"))?;
    let (ty, big_endian) = number_type(ty)
        .ok_or_else(|| format!("{key}: unknown type '{}' (u8, i8, u16le, u16be, ... f64be)", BStr::new(trim(ty))))?;
    let (rest, scale) = split_scale(key, rest, scaled)?;
    let offset = offset(rest)?;
    if !scaled && ty.is_float() {
        return Err(format!("{key}: must be an integer type (u8 ... u64be)"));
    }
    Ok(HeaderField { ty, big_endian, offset, scale })
}

/// "TYPE @ OFFSET == VALUE" or "\"text\" @ OFFSET"
fn header_match(key: &str, name: &str, v: &[u8]) -> Res<HeaderMatch> {
    if name.is_empty() {
        return Err("match: write match.NAME = ...".into());
    }
    let name = name.to_string();
    if let Some((left, at)) = v.rsplit_once_str("@") {
        if let Some(bytes) = quoted(trim(left)) {
            if bytes.is_empty() {
                return Err(format!("{key}: the text is empty"));
            }
            return Ok(HeaderMatch { name, offset: offset(at)?, bytes: bytes.into() });
        }
    }
    let parts = v.split_once_str("@").and_then(|(ty, rest)| {
        let (at, value) = rest.split_once_str("==")?;
        (!ty.contains_str("==")).then_some((ty, at, trim(value)))
    });
    let (ty, at, value) = parts.ok_or_else(|| format!("{key}: write TYPE @ OFFSET == VALUE, or \"text\" @ OFFSET"))?;
    let (ty, big) = number_type(ty).ok_or_else(|| format!("{key}: unknown type '{}'", BStr::new(trim(ty))))?;
    let offset = offset(at)?;
    let shown = BStr::new(value);
    let bad = || format!("{key}: bad value '{shown}'");
    let bits = match ty {
        Number::F32 => (number(value).ok_or_else(bad)? as f32).to_bits().into(),
        Number::F64 => number(value).ok_or_else(bad)?.to_bits(),
        _ => {
            let (negative, digits) = match value.strip_prefix(b"-") {
                Some(d) if ty.is_signed() => (true, d),
                _ => (false, value),
            };
            let mag = whole(digits).ok_or_else(bad)?;
            let max = u64::MAX >> (64 - 8 * ty.bytes() + usize::from(ty.is_signed()));
            if mag > max + u64::from(negative) {
                return Err(format!("{key}: {shown} does not fit in {}", ty.name(big)));
            }
            if negative {
                mag.wrapping_neg()
            } else {
                mag
            }
        }
    };
    let mut bytes = vec![0; ty.bytes()];
    ty.store(bits, big, &mut bytes);
    Ok(HeaderMatch { name, offset, bytes })
}

fn words(s: &[u8]) -> Vec<String> {
    s.split(|c| is_space(*c)).filter(|w| !w.is_empty()).map(text).collect()
}

/// A field that a `[protobuf]` key names.
struct Target {
    /// `None`: a message.
    ty: Option<ProtoType>,
    path: Vec<u32>,
    field: Option<SchemaField>,
}
impl Target {
    fn type_name(&self) -> &'static str {
        self.ty.map_or("a message", ProtoType::name)
    }
}

/// Reads the `[protobuf]` keys.
struct ProtoReader {
    schema: Option<Schema>,
}
impl ProtoReader {
    fn key(&self, key: &str, v: &[u8], out: &mut ProtoFields) -> Res {
        if let Some(name) = key.strip_prefix("match.") {
            let m = self.matching(key, name, v, out.matches.len())?;
            if out.matches.iter().any(|x| x.name == m.name) {
                return Err(format!("{key} is set twice"));
            }
            out.matches.push(m);
            return Ok(());
        }
        let (slot, role) = match key {
            "fc" => (&mut out.fc, Role::Number),
            "rate" => (&mut out.rate, Role::Number),
            "gain" => (&mut out.gain, Role::Number),
            "time_ns" => (&mut out.time_ns, Role::Number),
            "index" => (&mut out.index, Role::Counter),
            "seq" => (&mut out.seq, Role::Counter),
            "samples" => (&mut out.samples, Role::Samples),
            "i" => (&mut out.i, Role::Array),
            _ => (&mut out.q, Role::Array),
        };
        *slot = Some(self.field(key, v, role)?);
        Ok(())
    }

    /// "6" or "6.1": field numbers, the second in the sub-message of the first.
    fn numbers(key: &str, s: &str) -> Res<Vec<u32>> {
        let mut path = Vec::new();
        for part in s.split('.') {
            if part.starts_with(|c: char| c.is_ascii_alphabetic()) {
                return Err(format!(
                    "{key}: '{part}' is a name: field names need proto = FILE in [protobuf]; else write the field number"
                ));
            }
            let n = crate::wire::digits(part, 10).filter(|n| (1..=pb::MAX_FIELD).contains(n));
            path.push(n.ok_or_else(|| {
                format!("{key}: bad field number '{part}' in '{s}' (1 to 536870911; a field in a sub-message is 6.1)")
            })?);
            if path.len() > MAX_PROTO_PATH {
                return Err(format!("{key}: more than {MAX_PROTO_PATH} field numbers"));
            }
        }
        Ok(path)
    }

    /// The field at `path`, with its type: from `type_word`, or from the .proto file,
    /// where the two must agree.
    fn target(&self, key: &str, type_word: Option<&str>, path: &str) -> Res<Target> {
        let declared = match type_word {
            None => None,
            Some(w) => Some(ProtoType::parse(&w.to_ascii_lowercase()).ok_or_else(|| {
                format!(
                    "{key}: unknown type '{w}' (double, float, int32, int64, uint32, uint64, sint32, sint64, \
                     fixed32, fixed64, sfixed32, sfixed64, bool, enum, bytes, string)"
                )
            })?),
        };
        let Some(schema) = &self.schema else {
            let ty = declared.ok_or_else(|| {
                format!(
                    "{key}: write TYPE FIELD, e.g. double 3, or uint32 6.1 for a field in a sub-message (the type \
                     can be left out with proto = FILE in [protobuf])"
                )
            })?;
            return Ok(Target { ty: Some(ty), path: Self::numbers(key, path)?, field: None });
        };
        let f = schema.resolve(path).map_err(|e| format!("{key}: {e}"))?;
        let ty = match f.kind {
            FieldKind::Message => None,
            FieldKind::Enum(_) => Some(ProtoType::Enum),
            FieldKind::Scalar(t) => Some(t),
        };
        let t = Target { ty, path: f.path.clone(), field: Some(f) };
        if let (Some(w), Some(f)) = (type_word, &t.field) {
            if ty.is_none() || declared != ty {
                return Err(format!("{key}: {} is {} in the .proto file, not {w}", f.name, t.type_name()));
            }
        }
        Ok(t)
    }

    /// "\[TYPE\] PATH \[* SCALE\]"; for the arrays "\[packed | unpacked\] \[TYPE\] PATH".
    fn field(&self, key: &str, v: &[u8], role: Role) -> Res<ProtoField> {
        let (v, scale) = split_scale(key, v, role == Role::Number)?;
        let words = words(v);
        let mut w = &words[..];
        let array = matches!(role, Role::Array | Role::Samples);
        let mut packing = None;
        if let [first, rest @ ..] = w {
            if array && (first.eq_ignore_ascii_case("packed") || first.eq_ignore_ascii_case("unpacked")) {
                packing = Some(first.eq_ignore_ascii_case("packed"));
                w = rest;
            }
        }
        let t = match w {
            [path] => self.target(key, None, path)?,
            [ty, path] => self.target(key, Some(ty), path)?,
            _ => {
                return Err(format!(
                    "{key}: write TYPE FIELD, e.g. double 3, or uint32 6.1 for a field in a sub-message"
                ));
            }
        };
        let is_number = |t: &ProtoType| t.is_float() || t.is_integer();
        let must = |what: &str| format!("{key}: {what}, not {}", t.type_name());
        let ty = match role {
            Role::Number => t.ty.filter(is_number).ok_or_else(|| must("must be a number type"))?,
            Role::Counter => {
                t.ty.filter(|t| t.is_integer()).ok_or_else(|| must("must be an integer type (int32 ... sfixed64)"))?
            }
            Role::Samples if t.ty == Some(ProtoType::Bytes) => {
                if packing.is_some() {
                    return Err(format!("{key}: packed and unpacked are for number arrays, not bytes"));
                }
                ProtoType::Bytes
            }
            Role::Samples | Role::Array => {
                let bytes = if role == Role::Samples { "bytes, or " } else { "" };
                let what = format!("the samples are {bytes}an array of float, double or an integer type");
                t.ty.filter(is_number).ok_or_else(|| must(&what))?
            }
        };
        let mut packed = packing.unwrap_or(true);
        let mut name = String::new();
        if let Some(f) = t.field {
            // The .proto file says if the field is repeated, and if it is packed.
            if array && ty != ProtoType::Bytes && !f.repeated {
                return Err(format!("{key}: {} is not repeated: the samples are an array", f.name));
            }
            if !array && f.repeated {
                return Err(format!("{key}: {} is repeated: wvt reads one value", f.name));
            }
            packed = packing.unwrap_or(!array || f.packed);
            name = f.name;
        }
        Ok(ProtoField { ty, path: t.path, name, scale, packed })
    }

    /// "\[TYPE\] PATH == VALUE", "\[string\] PATH == \"text\"" or "present PATH". With proto =
    /// FILE, the VALUE of an enum can be its name.
    fn matching(&self, key: &str, name: &str, v: &[u8], so_far: usize) -> Res<ProtoMatch> {
        if name.is_empty() {
            return Err("match: write match.NAME = ...".into());
        }
        if so_far >= MAX_PROTO_MATCHES {
            return Err(format!("{key}: at most {MAX_PROTO_MATCHES} matches"));
        }
        let name = name.to_string();
        let value = v.split_once_str("==");
        let w = words(value.map_or(v, |v| v.0));
        if let ([present, path], None) = (&w[..], value) {
            if present.eq_ignore_ascii_case("present") {
                let path = match &self.schema {
                    Some(s) => s.resolve(path).map_err(|e| format!("{key}: {e}"))?.path,
                    None => Self::numbers(key, path)?,
                };
                return Ok(ProtoMatch { name, ty: ProtoType::Uint32, path, value: MatchValue::Present });
            }
        }
        let (type_word, path, value) = match (&w[..], value) {
            ([path], Some((_, v))) => (None, path, trim(v)),
            ([ty, path], Some((_, v))) => (Some(ty.as_str()), path, trim(v)),
            _ => {
                return Err(format!("{key}: write TYPE FIELD == VALUE, string FIELD == \"text\", or present FIELD"));
            }
        };
        let t = self.target(key, type_word, path)?;
        let field_name = t.field.as_ref().map_or("", |f| &f.name);
        let Some(ty) = t.ty else {
            return Err(format!("{key}: {field_name} is a message: use present {path}"));
        };
        if t.field.as_ref().is_some_and(|f| f.repeated) {
            return Err(format!("{key}: {field_name} is repeated: wvt matches one value"));
        }
        let value = if matches!(ty, ProtoType::String | ProtoType::Bytes) {
            let t = quoted(value).ok_or_else(|| format!("{key}: write the text in quotes"))?;
            MatchValue::Text(t.into())
        } else {
            let mut number = text(value);
            if let Some(SchemaField { kind: FieldKind::Enum(e), .. }) = &t.field {
                if number.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
                    number = enum_value(e, &number).map_err(|e| format!("{key}: {e}"))?.to_string();
                }
            }
            MatchValue::Raw(ty.raw_text(&number).map_err(|e| format!("{key}: {e}"))?)
        };
        Ok(ProtoMatch { name, ty, path: t.path, value })
    }
}
