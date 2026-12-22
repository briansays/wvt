//! The network formats, for the comparison with C++ (`rust/cpp/parity_net.cpp`): each
//! result as text, in the words of the C++ side.
use std::fmt::Write;

use bstr::{BStr, BString};
use wvt_common::num::fmt_g;
use wvt_io::format::SampleFormat;
use wvt_net::format::{
    self, CounterEvent, Decoded, Encoding, Entry, HeaderField, MatchValue, MessageCounter, ProtoField, Samples,
    SocketType, StreamFormat, Target,
};
use wvt_net::tcp::{self, Endpoint, FrameReader};
use wvt_net::wire::{self, Event, Header, Info, Kind, Message, Tracker, UdpAddress};

use crate::wire::In;

fn g(v: f64) -> String {
    if v.is_nan() {
        "nan".into()
    } else {
        fmt_g(v, 17)
    }
}
fn hex(b: &[u8]) -> String {
    b.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}
fn or_error<T>(r: Result<T, String>, ok: impl FnOnce(T) -> String) -> String {
    r.map_or_else(|e| format!("error: {e}"), ok)
}

fn header(h: &Header) -> String {
    let kind = h.kind as u8;
    let fmt = h.fmt.short();
    let (fc, rate, gain) = (g(h.fc), g(h.rate), g(h.gain));
    format!("{kind} {fmt} {} {} {} {} {} {fc} {rate} {gain}", h.flags, h.stream_id, h.count, h.index, h.time_ns)
}
fn message(m: &Message) -> String {
    format!("{} [{}] '{}' '{}'", header(&m.h), hex(m.samples), m.info.driver, m.info.description)
}

fn field(name: &str, f: &Option<HeaderField>) -> String {
    f.map_or(String::new(), |f| format!(" {name}={}@{}*{}", f.ty.name(f.big_endian), f.offset, g(f.scale)))
}
fn path(p: &[u32]) -> String {
    p.iter().map(u32::to_string).collect::<Vec<_>>().join(".")
}
fn proto_field(name: &str, f: Option<&ProtoField>) -> String {
    f.map_or(String::new(), |f| {
        format!(" {name}={} {} '{}'*{} {}", f.ty.name(), path(&f.path), f.name, g(f.scale), u8::from(f.packed))
    })
}
fn layout(f: &StreamFormat) -> String {
    let mut s = String::new();
    match &f.encoding {
        Encoding::Wvt => s += "wvt",
        Encoding::Binary(h) => {
            let _ = write!(s, "binary {}", h.bytes);
            for m in &h.matches {
                let _ = write!(s, " match.{}@{}={}", BStr::new(&m.name), m.offset, hex(&m.bytes));
            }
            for (n, f) in [("fc", &h.fc), ("rate", &h.rate), ("gain", &h.gain), ("time_ns", &h.time_ns)] {
                s += &field(n, f);
            }
            for (n, f) in [("index", &h.index), ("seq", &h.seq), ("count", &h.count)] {
                s += &field(n, f);
            }
        }
        Encoding::Protobuf(p) => {
            s += "protobuf";
            if let Some(x) = &p.schema {
                let _ = write!(s, " {} {}", x.file, x.message);
            }
            for m in &p.matches {
                let v = match &m.value {
                    MatchValue::Raw(v) => format!("{} {v}", m.ty.name()),
                    MatchValue::Text(t) => format!("{} {}", m.ty.name(), hex(t)),
                    MatchValue::Present => "present".into(),
                };
                let _ = write!(s, " match.{}@{}={v}", m.name, path(&m.path));
            }
            for (n, f) in [("fc", &p.fc), ("rate", &p.rate), ("gain", &p.gain), ("time_ns", &p.time_ns)] {
                s += &proto_field(n, f.as_ref());
            }
            for (n, f) in [("index", &p.index), ("seq", &p.seq)] {
                s += &proto_field(n, f.as_ref());
            }
            match &p.samples {
                Samples::Interleaved(f) => s += &proto_field("samples", Some(f)),
                Samples::Split { i, q } => s += &(proto_field("i", Some(i)) + &proto_field("q", Some(q))),
            }
        }
    }
    s
}
fn describe(f: &StreamFormat) -> String {
    let socket = match f.socket {
        SocketType::Dish => "dish",
        SocketType::Sub => "sub",
        SocketType::Pull => "pull",
    };
    let l = &f.samples;
    let flags = [f.tcp(), f.bind, l.big_endian, l.swap_iq].map(|b| if b { '1' } else { '0' });
    let publish = match f.check_publish() {
        Ok(()) if f.is_builtin() => String::new(),
        Ok(()) => format!("{} {}", f.publish_max_samples(), f.publish_max_bytes()),
        Err(e) => e,
    };
    format!(
        "'{}' '{}' {socket} {} '{}' '{}' '{}' {} {} {} {} {} {}\n{}\n{}\nseq {} rate {}\n{publish}",
        f.name,
        f.description,
        flags.iter().collect::<String>(),
        f.address,
        f.topic,
        f.group,
        f.frame.unwrap_or(0),
        f.max_bytes,
        l.fmt.short(),
        g(f.fixed.rate),
        g(f.fixed.fc),
        g(f.fixed.gain),
        layout(f),
        f.summary(),
        f.seq_bits().unwrap_or(0),
        u8::from(f.rate_in_message()),
    )
}
fn entry(e: &Entry) -> String {
    let w = e.warnings.join("\n");
    or_error(e.format.as_ref().map_err(String::clone), describe) + "\nwarnings:\n" + &w
}
fn target(t: Result<Target, String>) -> String {
    or_error(t, |t| {
        let wvt = u8::from(matches!(t, Target::Wvt(_)));
        format!("{wvt} {} {} {}", t.endpoint(), t, t.port())
    })
}
fn load(id: &str, text: &BString, dir: &BString) -> Entry {
    if id == "wvt" {
        let f = StreamFormat::builtin();
        let (id, name) = (f.id.clone(), f.name.clone());
        return Entry { id, name, path: BString::default(), format: Ok(f), warnings: Vec::new() };
    }
    format::parse(text, &wvt_common::os::join(dir, id))
}

/// `None`: the message does not fit.
pub fn call(op: u32, i: &mut In) -> Option<BString> {
    let mut out = String::new();
    match op {
        // A message of the wire format, and the same packed again.
        100 => {
            let m: BString = i.get()?;
            out = or_error(wire::parse(&m), |p| {
                let again = match p.h.kind {
                    Kind::Info => wire::pack_info(&p.h, &p.info),
                    Kind::Data => wire::pack_header(&p.h).to_vec(),
                };
                format!("{}\n{}", message(&p), hex(&again))
            });
        }
        101 => {
            let (driver, description) = i.get()?;
            out = hex(&wire::pack_info(&Header::default(), &Info { driver, description }));
        }
        // An address in each place that has one.
        102 => {
            let s = i.get::<String>()?;
            let udp = UdpAddress::parse(&s).map(|a| format!("{a} {}", u8::from(a.multicast())));
            out = [
                or_error(udp, |s| s),
                or_error(Endpoint::parse(&s, false), |e| e.to_string()),
                or_error(Endpoint::parse(&s, true), |e| format!("{e} {}", u8::from(e.any()))),
                or_error(tcp::check_builtin_address(&s), |()| "ok".into()),
                tcp::default_publish_address(&s),
            ]
            .join("\n");
        }
        // The sample index and the message counter.
        103 => {
            let (bits, steps) = i.get::<(u32, Vec<(u64, u32, u32)>)>()?;
            let (mut t, mut c) = (Tracker::default(), MessageCounter::new(bits));
            for (index, stream_id, count) in steps {
                let e = match t.next(&Header { index, stream_id, count, ..Default::default() }) {
                    Event::First => (0, 0),
                    Event::InOrder => (1, 0),
                    Event::Lost(n) => (2, n),
                    Event::Late => (3, 0),
                    Event::NewStream => (4, 0),
                };
                let f = match c.next(index) {
                    CounterEvent::First => (0, 0),
                    CounterEvent::InOrder => (1, 0),
                    CounterEvent::Lost(n) => (2, n),
                    CounterEvent::Late => (3, 0),
                    CounterEvent::Restart => (4, 0),
                };
                let _ = writeln!(out, "{} {} {} {} {}", e.0, e.1, t.expected()?, f.0, f.1);
            }
        }
        // The frames of a connection, in two pieces.
        104 => {
            let (a, b) = i.get::<(BString, BString)>()?;
            let mut r = FrameReader::default();
            for p in [a, b] {
                r.feed(&p);
                loop {
                    match r.next_message() {
                        Ok(Some(m)) => out += &(hex(m) + "\n"),
                        Ok(None) => break,
                        Err(e) => return Some(format!("{out}error: {e}").into()),
                    }
                }
            }
            let _ = write!(out, "hello {}", u8::from(r.got_hello()));
        }
        // A format file.
        110 => {
            let (id, text, dir) = i.get::<(String, BString, BString)>()?;
            out = entry(&load(&id, &text, &dir));
        }
        // An address with a format.
        111 => {
            let (id, text, address) = i.get::<(String, BString, String)>()?;
            let f = load(&id, &text, &"".into()).format.ok()?;
            out = target(f.subscribe_target(&address)) + "\n" + &target(f.publish_target(&address));
        }
        // The formats of two files, and two addresses.
        112 => {
            let (id, text, a) = i.get::<(String, BString, String)>()?;
            let (id2, text2, b) = i.get::<(String, BString, String)>()?;
            let (rx, tx) = (load(&id, &text, &"".into()).format.ok()?, load(&id2, &text2, &"".into()).format.ok()?);
            out = u8::from(format::publish_reaches_subscriber(&rx, &a, &tx, &b)).to_string();
        }
        // Decodes messages.
        113 => {
            let (id, text, messages) = i.get::<(String, BString, Vec<BString>)>()?;
            let f = load(&id, &text, &"".into()).format.ok()?;
            let mut scratch = Vec::new();
            for m in messages {
                out += &or_error(f.decode(&m, &mut scratch), |d: Decoded| {
                    let seq = d.seq.map_or(String::new(), |s| format!(" seq {s}"));
                    format!("{}{seq} {}", message(&d.message), u8::from(d.has_index))
                });
                out.push('\n');
            }
        }
        // Encodes a message.
        114 => {
            let (id, text, samples) = i.get::<(String, BString, BString)>()?;
            let (native, fc, rate, gain) = i.get::<(SampleFormat, f64, f64, f64)>()?;
            let (time_ns, index, seq) = i.get()?;
            let f = load(&id, &text, &"".into()).format.ok()?;
            let h = Header { fc, rate, gain, time_ns, index, ..Default::default() };
            let mut b = Vec::new();
            out = or_error(f.encode(&h, seq, native, &samples, &mut b), |()| hex(&b));
        }
        // The formats of a folder.
        115 => {
            let dir: BString = i.get()?;
            for e in format::scan(&dir) {
                let _ = write!(out, "{} '{}' {}\n{}\n", e.id, e.name, e.path, entry(&e));
            }
        }
        _ => return None,
    }
    Some(out.into())
}
