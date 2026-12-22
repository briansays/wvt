//! Message formats from configuration files (issue #101). One file
//! (`<config folder>/zmq_*.ini`) describes one message structure: the socket, how the
//! values and the samples lie in a message, and the values that the message does not
//! give. A subscriber decodes each message with it into the same [`Message`] that
//! [`wire::parse`] gives; a publisher does the reverse.
//!
//! The built-in format "wvt" is the wvt wire format ([`crate::wire`]). It is always
//! there, also without a config folder.
//!
//! The file format (INI; "#" or ";" starts a comment at the line start or after a space;
//! numbers as in wvt.conf, e.g. 2.4e6):
//!
//! ```text
//! [format]   name, description, encoding = binary | protobuf
//! [socket]   type = dish | sub | pull, transport = udp | tcp,
//!            mode = bind | connect, address, topic (sub), group (dish),
//!            frames = last | N, max_bytes
//! [header]   bytes, match.NAME = TYPE @ OFFSET == VALUE | "text" @ OFFSET,
//!            fc | rate | gain | time_ns | index | seq | count = TYPE @ OFFSET [* SCALE]
//! [samples]  format = cu8 | ci8 | ci16 | ci32 | cf32 | cf64,
//!            endian = little | big, order = iq | qi
//! [stream]   rate, fc, gain: the values that the message does not give
//! ```
//!
//! TYPE: u8, i8, u16le, u16be, i16le, ... u64be, i64be, f32le, f32be, f64le, f64be.
//!
//! A Protobuf format (issue #118) has a `[protobuf]` section in place of `[header]`. Each
//! field is named by its number in the .proto file; a dotted path reaches a field in a
//! sub-message:
//!
//! ```text
//! [protobuf] proto = FILE, message = NAME   (to use the field names)
//!            match.NAME = PTYPE PATH == VALUE | string PATH == "text" | present PATH,
//!            fc | rate | gain | time_ns | index | seq = PTYPE PATH [* SCALE],
//!            samples = [packed | unpacked] ETYPE PATH  (I and Q interleaved),
//!            or i = ... and q = ... (two arrays)
//! ```
//!
//! PTYPE: a scalar type of Protobuf. ETYPE: the numeric ones, or bytes (the samples as
//! `[samples]` describes them). Integer elements are values of `[samples]` format (cu8,
//! ci8, ci16, ci32; default ci16). With proto = FILE, PATH can use the field names
//! (iq.rate_hz), TYPE can be left out, and an enum match can use the name of the value.
mod header;
mod parse;
mod proto;
mod samples;
mod schema;

use bstr::{BStr, BString, ByteSlice};
use wvt_common::os;
use wvt_io::format::SampleFormat;

pub use header::{HeaderField, HeaderLayout, HeaderMatch, Number};
pub use proto::{MatchValue, ProtoField, ProtoLayout, ProtoMatch, ProtoType, Samples, SchemaName};
pub use samples::SampleLayout;

use crate::tcp::{self, udp_address};
use crate::wire::{self, digits, trim, Header, Message, UdpAddress};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SocketType {
    /// On UDP; the others are on TCP.
    #[default]
    Dish,
    Sub,
    Pull,
}

/// How the values and the samples lie in a message.
#[derive(Debug, Clone, PartialEq)]
pub enum Encoding {
    /// The wvt wire format.
    Wvt,
    /// A header of a fixed size, then the samples.
    Binary(HeaderLayout),
    Protobuf(Box<ProtoLayout>),
}

/// The values that every message has: from it, or from `[stream]`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Fixed {
    pub rate: f64,
    pub fc: f64,
    pub gain: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StreamFormat {
    /// "wvt", or the file name without "zmq_" and ".ini".
    pub id: String,
    /// For lists.
    pub name: String,
    pub description: String,
    /// The file; empty for the built-in format.
    pub path: BString,
    pub encoding: Encoding,
    pub socket: SocketType,
    /// The subscriber binds, else it connects.
    pub bind: bool,
    /// The default for the address; empty = wvt's default.
    pub address: String,
    /// Sub: the topic prefix; empty = all messages.
    pub topic: BString,
    /// Dish: the group to join.
    pub group: BString,
    /// The frame with the data, from 1; `None` = the last.
    pub frame: Option<usize>,
    pub max_bytes: usize,
    pub samples: SampleLayout,
    pub fixed: Fixed,
}

/// A decoded message.
#[derive(Debug, Clone, PartialEq)]
pub struct Decoded<'a> {
    pub message: Message<'a>,
    /// `message.h.index` is from the message.
    pub has_index: bool,
    /// The message counter.
    pub seq: Option<u64>,
}

/// A datagram, as the built-in format.
const DATAGRAM_BYTES: usize = wire::HEADER_BYTES + wire::MAX_PAYLOAD;
const TCP_MESSAGE_BYTES: usize = 256 << 10;

impl StreamFormat {
    pub fn builtin() -> StreamFormat {
        StreamFormat {
            id: "wvt".into(),
            name: "wvt".into(),
            description: "The wvt stream: TCP (or RADIO/DISH on UDP), a 64-byte header with the frequency, rate, \
                          format and gain"
                .into(),
            path: BString::default(),
            encoding: Encoding::Wvt,
            socket: SocketType::Dish,
            bind: true,
            address: String::new(),
            topic: BString::default(),
            group: wire::GROUP.into(),
            frame: None,
            max_bytes: 8192,
            samples: SampleLayout::default(),
            fixed: Fixed::default(),
        }
    }
    pub fn is_builtin(&self) -> bool {
        self.encoding == Encoding::Wvt
    }
    pub fn tcp(&self) -> bool {
        self.socket != SocketType::Dish
    }

    /// The sample format that the decoder delivers: the one of the file when the ring
    /// carries it (cu8, ci16, cf32), else cf32. `None`: the message says it.
    pub fn ring_format(&self) -> Option<SampleFormat> {
        (!self.is_builtin()).then(|| samples::ring_format(self.samples.fmt))
    }
    /// The bits of the message counter (`seq`), if there is one.
    pub fn seq_bits(&self) -> Option<u32> {
        match &self.encoding {
            Encoding::Wvt => None,
            Encoding::Binary(h) => h.seq.map(|f| 8 * f.ty.bytes() as u32),
            Encoding::Protobuf(p) => p.seq.as_ref().map(|f| f.ty.counter_bits()),
        }
    }
    /// The sample rate comes from each message, not from `[stream]`.
    pub fn rate_in_message(&self) -> bool {
        match &self.encoding {
            Encoding::Wvt => true,
            Encoding::Binary(h) => h.rate.is_some(),
            Encoding::Protobuf(p) => p.rate.is_some(),
        }
    }

    /// Decodes one message (one frame). The samples are in `ring_format`: in the input,
    /// or in `scratch` after a conversion. `Err`: why it does not match or is not valid.
    /// The built-in format passes info and end messages through.
    pub fn decode<'a>(&self, p: &'a [u8], scratch: &'a mut Vec<u8>) -> Result<Decoded<'a>, String> {
        if !self.is_builtin() && p.len() > self.max_bytes {
            return Err(format!("too large ({} bytes; max_bytes = {})", p.len(), self.max_bytes));
        }
        match &self.encoding {
            Encoding::Wvt => Ok(Decoded { message: wire::parse(p)?, has_index: true, seq: None }),
            Encoding::Binary(h) => h.decode(&self.samples, &self.fixed, p, scratch),
            Encoding::Protobuf(l) => l.decode(&self.samples, &self.fixed, p, scratch),
        }
    }

    /// Writes one data message (not of the built-in format) in `out`: the values of `h`,
    /// the message counter `seq`, and the samples, which are in the format `native` of the
    /// ring. `Err`: a value does not fit in its field, e.g. fc = 2.4e9 in a u16 field.
    pub fn encode(
        &self,
        h: &Header,
        seq: u64,
        native: SampleFormat,
        samples: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(), String> {
        out.clear();
        match &self.encoding {
            Encoding::Wvt => Err("the built-in format".into()),
            Encoding::Binary(l) => l.encode(&self.samples, h, seq, native, samples, out),
            Encoding::Protobuf(l) => l.encode(&self.samples, h, seq, native, samples, out),
        }
    }

    /// Checks that wvt can publish with this format. Every field has a value that wvt
    /// knows, so this is about the frames and the size.
    pub fn check_publish(&self) -> Result<(), String> {
        if self.is_builtin() {
            return Ok(());
        }
        let topic = self.socket == SocketType::Sub && !self.topic.is_empty();
        let name = &self.name;
        match self.frame {
            Some(n) if topic && n != 2 => {
                return Err(format!(
                    "the format '{name}' has a topic: wvt sends it as frame 1 and the data as frame 2, so set frames \
                     = last or 2"
                ));
            }
            Some(n) if !topic && n != 1 => {
                return Err(format!(
                    "the format '{name}' reads frame {n}: wvt sends one frame (two with a topic), so set frames = \
                     last or 1"
                ));
            }
            _ => {}
        }
        if self.publish_max_samples() == 0 {
            let why = match &self.encoding {
                Encoding::Binary(h) => format!(" after the header of {} bytes", h.bytes),
                _ => " (max_bytes)".into(),
            };
            return Err(format!("the format '{name}': no sample fits in a message{why}"));
        }
        Ok(())
    }
    fn publish_limit(&self) -> usize {
        if self.tcp() {
            self.max_bytes.min(TCP_MESSAGE_BYTES)
        } else {
            DATAGRAM_BYTES
        }
    }
    /// The most samples in one message: a datagram holds at most 8064 bytes, a TCP
    /// message at most `max_bytes` and 256 KiB, and a count field limits it too. 0 if not
    /// even one sample fits.
    pub fn publish_max_samples(&self) -> usize {
        match &self.encoding {
            Encoding::Wvt => (DATAGRAM_BYTES - wire::HEADER_BYTES) / self.samples.fmt.bytes(),
            Encoding::Binary(h) => h.max_samples(&self.samples, self.publish_limit()),
            Encoding::Protobuf(p) => p.max_samples(&self.samples, self.publish_limit().min(self.max_bytes)).0,
        }
    }
    /// The largest message that the publisher sends.
    pub fn publish_max_bytes(&self) -> usize {
        match &self.encoding {
            Encoding::Wvt => DATAGRAM_BYTES,
            Encoding::Binary(h) => h.bytes + self.publish_max_samples() * self.samples.fmt.bytes(),
            Encoding::Protobuf(p) => p.max_samples(&self.samples, self.publish_limit()).1,
        }
    }

    /// Where the subscriber receives: `typed`, else the address of the file, else (dish
    /// only) the default address.
    ///
    /// - dish: "a.b.c.d\[:port\]" or "iface;group\[:port\]"
    /// - sub and pull: "host:port"; "*:port" binds on all interfaces (mode = bind)
    ///
    /// A "udp://" or "tcp://" before it must fit the socket. The built-in format is TCP;
    /// "udp://ADDR" or a multicast group keeps it on UDP.
    pub fn subscribe_target(&self, typed: &str) -> Result<Target, String> {
        self.target(self.bind, typed)
    }
    /// Where the publisher sends: as `subscribe_target`, from the other side. A dish
    /// binds and its RADIO sends to the address; sub and pull: the other mode. The
    /// built-in format on TCP listens.
    pub fn publish_target(&self, typed: &str) -> Result<Target, String> {
        if self.is_builtin() {
            let t = trim(typed);
            return match builtin_address(t) {
                Ok(t) => Ok(Target::Wvt(tcp::Endpoint::parse(t, true)?)),
                Err(t) => udp_target(t),
            };
        }
        self.target(if self.tcp() { !self.bind } else { self.bind }, typed)
    }
    fn target(&self, bind: bool, typed: &str) -> Result<Target, String> {
        let mut t = trim(if typed.is_empty() { &self.address } else { typed });
        if self.is_builtin() {
            let t = match builtin_address(t) {
                Ok(t) => t,
                Err(t) => return udp_target(t),
            };
            // Without an address: a publisher on this computer.
            let t = if t.is_empty() { wire::default_address().to_string() } else { t.into() };
            return Ok(Target::Wvt(tcp::Endpoint::parse(&t, false)?));
        }
        let (own, other) = if self.tcp() { ("tcp", "udp") } else { ("udp", "tcp") };
        for scheme in ["udp", "tcp"] {
            if let Some(rest) = t.strip_prefix(scheme).and_then(|r| r.strip_prefix("://")) {
                if scheme != own {
                    return Err(format!("the format '{}' receives on {own}, not {other}", self.name));
                }
                t = rest;
            }
        }
        if !self.tcp() {
            return udp_target(t);
        }
        if t.is_empty() {
            let file = match self.path.is_empty() {
                true => String::new(),
                false => format!(", or set address in [socket] of {}", self.path),
            };
            return Err(format!("no address: type host:port in the Address field{file}"));
        }
        let split = t.rsplit_once(':').and_then(|(host, port)| Some((host, parse_port(port)?)));
        let Some((host, port)) = split else {
            return Err(format!("'{t}': write host:port, e.g. 127.0.0.1:5555"));
        };
        if host.is_empty() || host.contains([' ', '\t', ';', '/']) {
            return Err(format!("'{t}': bad host '{host}'"));
        }
        if host == "*" && !bind {
            return Err(format!("'{t}': * (all interfaces) is for mode = bind; to connect, type the source's address"));
        }
        Ok(Target::Zmq { host: host.into(), port })
    }

    /// One line about the socket and the samples: "sub, tcp connect 127.0.0.1:5555, cf32".
    pub fn summary(&self) -> String {
        let socket = match self.socket {
            SocketType::Dish => "dish, udp",
            SocketType::Sub => "sub, tcp",
            SocketType::Pull => "pull, tcp",
        };
        let mut s = format!("{socket} {}", if self.bind { "bind" } else { "connect" });
        if !self.address.is_empty() {
            s = format!("{s} {}", self.address);
        }
        let big = if self.samples.big_endian { " big endian" } else { "" };
        let order = if self.samples.swap_iq { " (Q, I)" } else { "" };
        let name = self.samples.fmt.name();
        match &self.encoding {
            Encoding::Wvt => s + ", the wvt header",
            Encoding::Binary(_) => format!("{s}, {name}{big}{order}"),
            Encoding::Protobuf(p) => {
                let schema = match &p.schema {
                    Some(x) => format!("{} ({}), ", x.message, x.file),
                    None => String::new(),
                };
                let (ty, what) = match &p.samples {
                    Samples::Interleaved(f) => (f.ty, format!("samples in field {}", f.label())),
                    Samples::Split { i, q } => (i.ty, format!("i and q in fields {} and {}", i.label(), q.label())),
                };
                let values = if ty.is_float() { String::new() } else { format!(" ({name}{big})") };
                format!("{s}, protobuf, {schema}{} {what}{values}{order}", ty.name())
            }
        }
    }
}

/// Whether `t` is an address where a subscriber of the built-in format can receive
/// (zmq.address in the configuration file).
pub fn check_builtin_address(t: &str) -> Result<(), String> {
    match udp_address(t) {
        Some(rest) => UdpAddress::parse(rest).map(drop),
        None => tcp::Endpoint::parse(t.strip_prefix("tcp://").unwrap_or(t), false).map(drop),
    }
}
/// An address of the built-in format, without the scheme: TCP, or `Err` for UDP.
fn builtin_address(t: &str) -> Result<&str, &str> {
    match t.strip_prefix("tcp://") {
        Some(t) => Ok(t),
        None => udp_address(t).map_or(Ok(t), Err),
    }
}
fn udp_target(t: &str) -> Result<Target, String> {
    Ok(Target::Udp(if t.is_empty() { wire::default_address() } else { UdpAddress::parse(t)? }))
}
/// A port as `strtoull` with base 0 reads it: 0x and octal are numbers there, but only
/// digits come here.
fn parse_port(s: &str) -> Option<u16> {
    digits(s, usize::MAX)?;
    parse::whole(s.as_bytes()).and_then(|p| u16::try_from(p).ok()).filter(|p| *p > 0)
}

/// Where a subscriber receives, or a publisher sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// The built-in format on TCP ([`crate::tcp`]), not libzmq.
    Wvt(tcp::Endpoint),
    /// RADIO / DISH.
    Udp(UdpAddress),
    /// The other sockets, on TCP.
    Zmq { host: String, port: u16 },
}
/// The address for messages: "127.0.0.1:5555".
impl std::fmt::Display for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Target::Wvt(e) => e.fmt(f),
            Target::Udp(a) => a.fmt(f),
            Target::Zmq { host, port } => write!(f, "{host}:{port}"),
        }
    }
}
impl Target {
    /// For `zmq_bind` and `zmq_connect`: "udp://...", "tcp://...".
    pub fn endpoint(&self) -> String {
        let scheme = if matches!(self, Target::Udp(_)) { "udp" } else { "tcp" };
        format!("{scheme}://{self}")
    }
    pub fn port(&self) -> u16 {
        match self {
            Target::Wvt(e) => e.port,
            Target::Udp(a) => a.port,
            Target::Zmq { port, .. } => *port,
        }
    }
}

/// True when a publisher with format `tx` on `tx_address` sends to the subscriber with
/// format `rx` on `rx_address`: the stream would come back to the wvt that sends it.
pub fn publish_reaches_subscriber(rx: &StreamFormat, rx_address: &str, tx: &StreamFormat, tx_address: &str) -> bool {
    let any = |h: &str| h == "*" || h == "0.0.0.0";
    let loopback = |h: &str| h == "localhost" || h.starts_with("127.");
    if rx.socket != tx.socket {
        return false;
    }
    let (Ok(a), Ok(b)) = (rx.subscribe_target(rx_address), tx.publish_target(tx_address)) else { return false };
    match (&a, &b) {
        // The subscriber connects to the port that this wvt listens on.
        (Target::Wvt(a), Target::Wvt(b)) => {
            let h = a.host.as_str();
            a.port == b.port && (h == b.host || loopback(h) || h == "::1" || (b.any() && any(h)))
        }
        (Target::Udp(a), Target::Udp(b)) => rx.group == tx.group && (a.ip, a.port) == (b.ip, b.port),
        // The publisher has the other mode than its file: it meets a subscriber of the same mode.
        (Target::Zmq { host: a, port }, Target::Zmq { host: b, port: tx_port }) => {
            rx.bind == tx.bind && port == tx_port && (a == b || any(a) || any(b) || (loopback(a) && loopback(b)))
        }
        _ => false,
    }
}

/// One entry of the format list: a format, or a file with an error.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub path: BString,
    pub format: Result<StreamFormat, String>,
    pub warnings: Vec<String>,
}

/// Reads the text of a format file. `path` gives the id, and the file name in the
/// messages ("zmq_x.ini:12: ...").
pub fn parse(text: &[u8], path: &[u8]) -> Entry {
    let file = os::base_name(path);
    let id = id_of(file);
    let mut p = parse::Parser::new(file.to_str_lossy().into(), path);
    let format = p.run(text).map(|f| StreamFormat { id: id.clone(), path: path.into(), ..f });
    let name = if p.name.is_empty() { id.clone() } else { p.name };
    let format = format.map(|f| StreamFormat { name: name.clone(), ..f });
    Entry { id, name, path: path.into(), format, warnings: p.warnings }
}
/// Reads a format file.
pub fn load(path: &[u8]) -> Entry {
    match std::fs::read(os::to_path(path)) {
        Ok(text) => parse(&text, path),
        Err(_) => {
            let id = id_of(os::base_name(path));
            let format = Err(format!("cannot read {}", BStr::new(path)));
            Entry { name: id.clone(), id, path: path.into(), format, warnings: Vec::new() }
        }
    }
}
/// "zmq_gnuradio.ini" -> "gnuradio"
fn id_of(file: &[u8]) -> String {
    let id = file.strip_prefix(b"zmq_").unwrap_or(file);
    id.strip_suffix(b".ini").unwrap_or(id).to_str_lossy().into()
}

/// The built-in format first, then the zmq_*.ini files of `dir`, sorted by file name.
/// `dir` may be empty (no config folder).
pub fn scan(dir: &[u8]) -> Vec<Entry> {
    let b = StreamFormat::builtin();
    let first =
        Entry { id: b.id.clone(), name: b.name.clone(), path: b.path.clone(), format: Ok(b), warnings: Vec::new() };
    let mut out = vec![first];
    if dir.is_empty() {
        return out;
    }
    for file in os::list_files(dir, "zmq_", ".ini") {
        let mut e = load(&os::join(dir, &file));
        if e.format.is_ok() {
            if find(&out, &e.id).is_some() {
                e.format = Err(format!(
                    "{file}: the name '{}' is taken (the built-in format or another file); rename the file",
                    e.id
                ));
            } else {
                let same = out.iter().filter(|o| o.format.is_ok() && o.name == e.name).count();
                let warning = format!("{file}: another format has the name '{}'", e.name);
                e.warnings.extend(std::iter::repeat_n(warning, same));
            }
        }
        out.push(e);
    }
    out
}
/// The entry with this id (any case).
pub fn find<'a>(list: &'a [Entry], id: &str) -> Option<&'a Entry> {
    list.iter().find(|e| e.id.eq_ignore_ascii_case(id))
}
/// The id of the built-in format: "" or "wvt" (any case).
pub fn is_builtin_id(id: &str) -> bool {
    id.is_empty() || id.eq_ignore_ascii_case("wvt")
}
/// The format with this id from the config folder `dir`.
pub fn resolve(dir: &[u8], id: &str) -> Result<StreamFormat, String> {
    if is_builtin_id(id) {
        return Ok(StreamFormat::builtin());
    }
    let mut list = scan(dir);
    let Some(at) = list.iter().position(|e| e.id.eq_ignore_ascii_case(id)) else {
        let why = match dir.is_empty() {
            true => "no config folder".into(),
            false => format!("no zmq_{id}.ini in {}", BStr::new(dir)),
        };
        return Err(format!("no ZMQ format '{id}' ({why})"));
    };
    list.swap_remove(at).format.map_err(|e| format!("ZMQ format '{id}': {e}"))
}

/// Follows a message counter (`seq`) of some bits, which wraps. A counter that jumps far,
/// or goes back by more than a few messages, is a source that started again.
#[derive(Debug, Clone)]
pub struct MessageCounter {
    mask: u64,
    expected: Option<u64>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CounterEvent {
    First,
    InOrder,
    /// So many messages are missing.
    Lost(u64),
    Late,
    Restart,
}
impl MessageCounter {
    /// A larger jump forward is a restart.
    const MAX_LOST: u64 = 1_000_000;
    /// A larger jump back is a restart.
    const MAX_LATE: u64 = 1000;

    pub fn new(bits: u32) -> Self {
        MessageCounter { mask: u64::MAX >> (64 - bits.clamp(1, 64)), expected: None }
    }
    /// Goes on from the counter that comes next.
    pub fn resume(bits: u32, expected: Option<u64>) -> Self {
        MessageCounter { expected, ..Self::new(bits) }
    }
    pub fn expected(&self) -> Option<u64> {
        self.expected
    }
    pub fn next(&mut self, seq: u64) -> CounterEvent {
        let mask = self.mask;
        let event = match self.expected {
            None => CounterEvent::First,
            Some(expected) => {
                let ahead = seq.wrapping_sub(expected) & mask;
                let behind = expected.wrapping_sub(seq) & mask; // 1: a repeat of the last message
                match () {
                    _ if ahead == 0 => CounterEvent::InOrder,
                    _ if behind <= Self::MAX_LATE.min(mask / 2) => return CounterEvent::Late,
                    _ if ahead <= Self::MAX_LOST.min(mask / 2) => CounterEvent::Lost(ahead),
                    _ => CounterEvent::Restart,
                }
            }
        };
        self.expected = Some(seq.wrapping_add(1) & mask);
        event
    }
    pub fn reset(&mut self) {
        self.expected = None;
    }
}
