//! The network for the C++ program (`rust/cpp/{zmq_wire,stream_tcp,zmq_format}.cpp`).
//! What runs for each message has its own C functions; the rest are functions by number.
use std::ffi::c_void;
use std::ptr::null_mut;
use std::time::Duration;

use bstr::BString;
use wvt_io::format::SampleFormat;
use wvt_net::format::{self, CounterEvent, Decoded, MessageCounter, Number, ProtoType, StreamFormat};
use wvt_net::tcp::{self, Client, Endpoint, Server};
use wvt_net::wire::{self, Event, Header, Info, Interface, Kind, Tracker, UdpAddress};

use crate::net_wire::{put_entry, put_target};
use crate::wire::{In, Wire};
use crate::{answer, guard, slice, slice_mut, WvtBuf};

const NO_BUF: WvtBuf = WvtBuf { data: null_mut(), len: 0 };
/// What a message is worth that a mistake in wvt stopped: it is dropped.
pub fn flat<T>(r: Result<Result<T, String>, &'static [u8]>) -> Result<T, String> {
    r.unwrap_or_else(|e| Err(String::from_utf8_lossy(e).into()))
}
pub fn error(e: &str) -> WvtBuf {
    answer(1, e.as_bytes())
}
fn millis(ms: i32) -> Duration {
    Duration::from_millis(ms.max(0) as u64)
}

/// `StreamHeader`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WvtStreamHeader {
    kind: i32,
    fmt: i32,
    flags: u32,
    stream_id: u32,
    count: u32,
    index: u64,
    fc: f64,
    rate: f64,
    gain: f64,
    time_ns: u64,
}
impl WvtStreamHeader {
    fn header(&self) -> Header {
        Header {
            kind: if self.kind == Kind::Info as i32 { Kind::Info } else { Kind::Data },
            fmt: SampleFormat::ALL.get(self.fmt as usize).copied().unwrap_or_default(),
            flags: self.flags as u8,
            stream_id: self.stream_id,
            count: self.count,
            index: self.index,
            fc: self.fc,
            rate: self.rate,
            gain: self.gain,
            time_ns: self.time_ns,
        }
    }
}
impl From<&Header> for WvtStreamHeader {
    fn from(h: &Header) -> Self {
        WvtStreamHeader {
            kind: h.kind as i32,
            fmt: h.fmt as i32,
            flags: h.flags.into(),
            stream_id: h.stream_id,
            count: h.count,
            index: h.index,
            fc: h.fc,
            rate: h.rate,
            gain: h.gain,
            time_ns: h.time_ns,
        }
    }
}
/// `StreamMessage` and `FormatExtra`.
#[repr(C)]
pub struct WvtStreamMessage {
    h: WvtStreamHeader,
    /// In the message that was read, or (`converted`) in the format until its next use.
    samples: *const u8,
    sample_bytes: usize,
    converted: bool,
    has_index: bool,
    has_seq: bool,
    seq: u64,
    /// Info messages: the driver and the description. Else null.
    info: WvtBuf,
}
fn give(d: &Decoded, input: &[u8]) -> WvtStreamMessage {
    let m = &d.message;
    let mut info = NO_BUF;
    if m.h.kind == Kind::Info {
        let mut b = Vec::new();
        (m.info.driver.clone(), m.info.description.clone()).put(&mut b);
        info = answer(0, &b);
    }
    WvtStreamMessage {
        h: (&m.h).into(),
        samples: m.samples.as_ptr(),
        sample_bytes: m.samples.len(),
        converted: !m.samples.is_empty() && !input.as_ptr_range().contains(&m.samples.as_ptr()),
        has_index: d.has_index,
        has_seq: d.seq.is_some(),
        seq: d.seq.unwrap_or(0),
        info,
    }
}

/// Reads a message of the wvt wire format. False: `why` tells the reason.
///
/// # Safety
/// `p` points to `len` bytes, which must stay while `out` is used; `out` and `why` can be written.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_wire_parse(
    p: *const u8,
    len: usize,
    out: *mut WvtStreamMessage,
    why: *mut WvtBuf,
) -> bool {
    // SAFETY: the caller's promise.
    let p = unsafe { slice(p, len) };
    let r = guard(|| wire::parse(p).map(|message| give(&Decoded { message, has_index: true, seq: None }, p)));
    // SAFETY: the caller's promise.
    unsafe { finish(flat(r), out, why) }
}
/// # Safety
/// `out` and `why` can be written.
pub unsafe fn finish<T>(r: Result<T, String>, out: *mut T, why: *mut WvtBuf) -> bool {
    // SAFETY: the caller's promise. C++ did not set the values, so nothing is dropped.
    unsafe {
        match r {
            Ok(v) => out.write(v),
            Err(e) => {
                why.write(error(&e));
                return false;
            }
        }
    }
    true
}
/// # Safety
/// `h` is a header, and `out` has room for its 64 bytes.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_wire_pack(h: *const WvtStreamHeader, out: *mut u8) {
    // SAFETY: the caller's promise.
    let (h, out) = unsafe { (&*h, slice_mut(out, wire::HEADER_BYTES)) };
    out.copy_from_slice(&wire::pack_header(&h.header()));
}
/// The bytes of a sample in the stream, or 0.
#[no_mangle]
pub extern "C" fn wvt_rust_wire_sample_bytes(fmt: i32) -> i32 {
    SampleFormat::ALL.get(fmt as usize).and_then(|f| wire::bytes_per_sample(*f)).unwrap_or(0) as i32
}

/// `StreamTracker` and `MessageCounter`: C++ keeps the state. Gives the event by its place in
/// the C++ enum.
///
/// # Safety
/// The pointers can be read and written.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_tracker_next(
    h: *const WvtStreamHeader,
    started: *mut bool,
    id: *mut u32,
    expected: *mut u64,
    lost: *mut u64,
) -> i32 {
    // SAFETY: the caller's promise.
    let (h, started, id, expected, lost) = unsafe { (&*h, &mut *started, &mut *id, &mut *expected, &mut *lost) };
    let mut t = Tracker::at(started.then_some((*id, *expected)));
    let event = t.next(&h.header());
    if let (Some(i), Some(e)) = (t.stream_id(), t.expected()) {
        (*started, *id, *expected) = (true, i, e);
    }
    *lost = if let Event::Lost(n) = event { n } else { 0 };
    match event {
        Event::First => 0,
        Event::InOrder => 1,
        Event::Lost(_) => 2,
        Event::Late => 3,
        Event::NewStream => 4,
    }
}
/// # Safety
/// The pointers can be read and written.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_counter_next(
    seq: u64,
    mask: u64,
    started: *mut bool,
    expected: *mut u64,
    lost: *mut u64,
) -> i32 {
    // SAFETY: the caller's promise.
    let (started, expected, lost) = unsafe { (&mut *started, &mut *expected, &mut *lost) };
    let mut c = MessageCounter::resume(mask.count_ones(), started.then_some(*expected));
    let event = c.next(seq);
    if let Some(e) = c.expected() {
        (*started, *expected) = (true, e);
    }
    *lost = if let CounterEvent::Lost(n) = event { n } else { 0 };
    match event {
        CounterEvent::First => 0,
        CounterEvent::InOrder => 1,
        CounterEvent::Lost(_) => 2,
        CounterEvent::Late => 3,
        CounterEvent::Restart => 4,
    }
}

/// A format that is in use, with a buffer for what it converts.
pub struct OpenFormat {
    format: StreamFormat,
    buf: Vec<u8>,
}
/// Null: the message is not a format, which is a mistake in the bridge.
///
/// # Safety
/// `p` points to `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_format_open(p: *const u8, len: usize) -> *mut OpenFormat {
    // SAFETY: the caller's promise.
    let mut i = In(unsafe { slice(p, len) });
    match i.get() {
        Some(format) if i.0.is_empty() => Box::into_raw(Box::new(OpenFormat { format, buf: Vec::new() })),
        _ => null_mut(),
    }
}
/// # Safety
/// `f` came from `wvt_rust_format_open` and nothing uses it any more.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_format_close(f: *mut OpenFormat) {
    if !f.is_null() {
        // SAFETY: the caller's promise.
        drop(unsafe { Box::from_raw(f) });
    }
}
/// As `wvt_rust_wire_parse`, with a format.
///
/// # Safety
/// `f` is an open format that only this thread uses; the rest as in `wvt_rust_wire_parse`.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_format_decode(
    f: *mut OpenFormat,
    p: *const u8,
    len: usize,
    out: *mut WvtStreamMessage,
    why: *mut WvtBuf,
) -> bool {
    // SAFETY: the caller's promise.
    let (f, p) = unsafe { (&mut *f, slice(p, len)) };
    let r = guard(|| f.format.decode(p, &mut f.buf).map(|d| give(&d, p)));
    // SAFETY: the caller's promise.
    unsafe { finish(flat(r), out, why) }
}
/// Writes a message. `out`: its bytes, until the next use of the format.
///
/// # Safety
/// `f` is an open format that only this thread uses, `h` is a header, `samples` points to `len`
/// bytes, `out`, `out_len` and `why` can be written.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_format_encode(
    f: *mut OpenFormat,
    h: *const WvtStreamHeader,
    seq: u64,
    native: i32,
    samples: *const u8,
    len: usize,
    out: *mut WvtBytes,
    why: *mut WvtBuf,
) -> bool {
    // SAFETY: the caller's promise.
    let (f, h, samples) = unsafe { (&mut *f, &*h, slice(samples, len)) };
    let native = SampleFormat::ALL.get(native as usize).copied().unwrap_or_default();
    let r = guard(|| f.format.encode(&h.header(), seq, native, samples, &mut f.buf));
    // SAFETY: the caller's promise.
    unsafe { finish(flat(r).map(|()| WvtBytes::of(&f.buf)), out, why) }
}
/// Bytes that this library keeps.
#[repr(C)]
pub struct WvtBytes {
    data: *const u8,
    len: usize,
}
impl WvtBytes {
    fn of(b: &[u8]) -> Self {
        WvtBytes { data: b.as_ptr(), len: b.len() }
    }
}

/// The next message of a connection in `p`: 1 with its place, 0 when more bytes are needed,
/// -1 with `why`.
///
/// # Safety
/// `p` points to `len` bytes; the other pointers can be read and written.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_tcp_frame(
    p: *const u8,
    len: usize,
    at: *mut usize,
    hello: *mut bool,
    out: *mut WvtBytes,
    why: *mut WvtBuf,
) -> i32 {
    // SAFETY: the caller's promise.
    let (p, at, hello) = unsafe { (slice(p, len), &mut *at, &mut *hello) };
    let r = flat(guard(|| tcp::next_frame(p, at, hello)));
    // SAFETY: the caller's promise.
    unsafe { one_of_three(r.map(|m| m.map(|m| WvtBytes::of(&p[m]))), out, why) }
}
/// # Safety
/// `out` and `why` can be written.
unsafe fn one_of_three(r: Result<Option<WvtBytes>, String>, out: *mut WvtBytes, why: *mut WvtBuf) -> i32 {
    match r {
        Ok(None) => 0,
        // SAFETY: the caller's promise.
        Ok(Some(m)) => i32::from(unsafe { finish(Ok(m), out, why) }),
        Err(e) => {
            // SAFETY: the caller's promise.
            unsafe { finish(Err(e), out, why) };
            -1
        }
    }
}

/// Null: `why` tells the reason.
///
/// # Safety
/// `host` points to `len` bytes; `why` can be written.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_server_listen(
    host: *const u8,
    len: usize,
    port: u16,
    why: *mut WvtBuf,
) -> *mut Server {
    // SAFETY: the caller's promise.
    let host = String::from_utf8_lossy(unsafe { slice(host, len) }).into_owned();
    let r = flat(guard(|| Server::listen(&Endpoint { host, port })));
    r.map_or_else(
        |e| {
            // SAFETY: the caller's promise.
            unsafe { why.write(error(&e)) };
            null_mut()
        },
        |s| Box::into_raw(Box::new(s)),
    )
}
/// # Safety
/// `s` came from `wvt_rust_server_listen` and nothing uses it any more.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_server_close(s: *mut Server) {
    if !s.is_null() {
        // SAFETY: the caller's promise.
        drop(unsafe { Box::from_raw(s) });
    }
}
/// # Safety
/// `s` is an open server.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_server_port(s: *const Server) -> i32 {
    // SAFETY: the caller's promise.
    unsafe { &*s }.port().into()
}
/// # Safety
/// `s` is an open server, `p` points to `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_server_broadcast(
    s: *const Server,
    p: *const u8,
    len: usize,
    samples: u32,
    limit: usize,
) {
    // SAFETY: the caller's promise.
    let (s, p) = unsafe { (&*s, slice(p, len)) };
    let _ = guard(|| {
        s.set_queue_limit(limit);
        s.broadcast(p, samples as usize);
    });
}
/// Writes the first message of a new client with `wvt_rust_greet`.
type Greeting = unsafe extern "C" fn(context: *mut c_void, out: *mut Vec<u8>);
/// # Safety
/// Only in a `Greeting`, with its `out`; `p` points to `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_greet(out: *mut Vec<u8>, p: *const u8, len: usize) {
    // SAFETY: the caller's promise.
    unsafe { (*out).extend_from_slice(slice(p, len)) };
}
/// Waits for the sockets once, or (`flush`) until everything is sent.
///
/// # Safety
/// `s` is an open server; `greeting` can be called with `context`, from this thread, until this returns.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_server_poll(
    s: *const Server,
    timeout_ms: i32,
    flush: bool,
    greeting: Greeting,
    context: *mut c_void,
) {
    // SAFETY: the caller's promise.
    let s = unsafe { &*s };
    let first = || {
        let mut out = Vec::new();
        // SAFETY: the caller's promise.
        unsafe { greeting(context, &mut out) };
        out
    };
    let _ = guard(|| match flush {
        true => s.flush(millis(timeout_ms), &first),
        false => s.poll(millis(timeout_ms), &first),
    });
}
/// The clients: ((peer, bytes in the queue), (messages, lost messages, lost samples), seconds).
///
/// # Safety
/// `s` is an open server.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_server_clients(s: *const Server) -> WvtBuf {
    // SAFETY: the caller's promise.
    let s = unsafe { &*s };
    let list = s
        .clients()
        .into_iter()
        .map(|c| ((c.peer, c.queued_bytes), (c.messages, c.dropped_messages, c.dropped_samples), c.seconds));
    let mut b = Vec::new();
    list.collect::<Vec<_>>().put(&mut b);
    answer(0, &b)
}
/// # Safety
/// `s` is an open server.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_server_count(s: *const Server) -> usize {
    // SAFETY: the caller's promise.
    unsafe { &*s }.client_count()
}
/// # Safety
/// `s` is an open server.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_server_accepted(s: *const Server) -> i64 {
    // SAFETY: the caller's promise.
    unsafe { &*s }.accepted() as i64
}

/// A connection, with its last message.
pub struct OpenClient {
    client: Client,
    message: Vec<u8>,
}
/// Null: `why` tells the reason.
///
/// # Safety
/// `host` points to `len` bytes; `why` can be written.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_client_connect(
    host: *const u8,
    len: usize,
    port: u16,
    timeout_ms: i32,
    why: *mut WvtBuf,
) -> *mut OpenClient {
    // SAFETY: the caller's promise.
    let host = String::from_utf8_lossy(unsafe { slice(host, len) }).into_owned();
    let to = Endpoint { host, port };
    match flat(guard(|| Client::connect(&to, millis(timeout_ms)).map_err(|e| e.text))) {
        Ok(client) => Box::into_raw(Box::new(OpenClient { client, message: Vec::new() })),
        Err(e) => {
            // SAFETY: the caller's promise.
            unsafe { why.write(error(&e)) };
            null_mut()
        }
    }
}
/// # Safety
/// `c` came from `wvt_rust_client_connect` and nothing uses it any more.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_client_close(c: *mut OpenClient) {
    if !c.is_null() {
        // SAFETY: the caller's promise.
        drop(unsafe { Box::from_raw(c) });
    }
}
/// 1: `out` is the next message, until the next call; 0: none in the time; -1: the connection
/// ended, and `why` tells the reason.
///
/// # Safety
/// `c` is an open connection that only this thread uses; `out` and `why` can be written.
#[no_mangle]
pub unsafe extern "C" fn wvt_rust_client_receive(
    c: *mut OpenClient,
    timeout_ms: i32,
    out: *mut WvtBytes,
    why: *mut WvtBuf,
) -> i32 {
    // SAFETY: the caller's promise.
    let c = unsafe { &mut *c };
    let r = flat(guard(|| c.client.receive(&mut c.message, millis(timeout_ms))));
    // SAFETY: the caller's promise.
    unsafe { one_of_three(r.map(|got| got.then(|| WvtBytes::of(&c.message))), out, why) }
}

/// The functions by number. `None`: the message does not fit.
pub fn call(op: u32, i: &mut In, o: &mut Vec<u8>) -> Option<Result<(), String>> {
    /// The error of a function goes to the caller.
    macro_rules! ok {
        ($r:expr) => {
            match $r {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            }
        };
    }
    match op {
        130 => {
            let (driver, description) = i.get()?;
            BString::from(wire::pack_info(&header(i)?, &Info { driver, description })).put(o);
        }
        131 => ok!(UdpAddress::parse(&i.get::<String>()?)).put(o),
        132 => {
            let (text, listen) = i.get::<(String, bool)>()?;
            let e = ok!(Endpoint::parse(&text, listen));
            (e.host, e.port).put(o);
        }
        133 => ok!(tcp::check_builtin_address(&i.get::<String>()?)),
        134 => tcp::default_publish_address(&i.get::<String>()?).put(o),
        // An interface: ((name, ip), (up, running), (loopback, point to point)).
        135 => {
            type Row = ((String, String), (bool, bool), (bool, bool));
            let all = i.get::<Vec<Row>>()?.into_iter().filter_map(|((name, ip), (up, running), (loopback, p2p))| {
                let ip = ip.parse::<std::net::Ipv4Addr>().ok()?.octets();
                Some(Interface { name, ip, up, running, loopback, point_to_point: p2p })
            });
            wire::pick_address(&all.collect::<Vec<_>>()).to_string().put(o);
        }
        136 => {
            let row = |i: Interface| {
                let ip = std::net::Ipv4Addr::from(i.ip).to_string();
                ((i.name, ip), (i.up, i.running), (i.loopback, i.point_to_point))
            };
            wire::interfaces().into_iter().map(row).collect::<Vec<_>>().put(o);
        }
        137 => wire::default_address().to_string().put(o),
        138 => {
            let p: BString = i.get()?;
            ok!(tcp::check_hello(p.first_chunk()?));
        }

        140 => StreamFormat::builtin().put(o),
        141 => {
            let (text, path) = i.get::<(BString, BString)>()?;
            put_entry(format::parse(&text, &path), o);
        }
        142 => put_entry(format::load(&i.get::<BString>()?), o),
        143 => {
            let list = format::scan(&i.get::<BString>()?);
            list.len().put(o);
            list.into_iter().for_each(|e| put_entry(e, o));
        }
        144 => {
            let (dir, id) = i.get::<(BString, String)>()?;
            ok!(format::resolve(&dir, &id)).put(o);
        }
        145 => {
            let f: StreamFormat = i.get()?;
            f.summary().put(o);
        }
        // Where the subscriber receives, or the publisher sends.
        146 => {
            let (f, typed, publish) = i.get::<(StreamFormat, String, bool)>()?;
            put_target(&ok!(if publish { f.publish_target(&typed) } else { f.subscribe_target(&typed) }), o);
        }
        147 => ok!(i.get::<StreamFormat>()?.check_publish()),
        148 => {
            let (rx, a, tx, b) = i.get::<(StreamFormat, String, StreamFormat, String)>()?;
            format::publish_reaches_subscriber(&rx, &a, &tx, &b).put(o);
        }
        // The numbers of a format: samples and bytes of the largest message, bits of the counter.
        149 => {
            let f: StreamFormat = i.get()?;
            (f.publish_max_samples(), f.publish_max_bytes(), f.seq_bits().unwrap_or(64)).put(o);
        }
        _ => return None,
    }
    Some(Ok(()))
}
/// The names of the types, in the order of the C++ enums: header fields little and big endian,
/// their bits, and Protobuf.
pub fn names(o: &mut Vec<u8>) {
    use Number as N;
    let numbers = [N::U8, N::I8, N::U16, N::I16, N::U32, N::I32, N::U64, N::I64, N::F32, N::F64];
    for big in [false, true] {
        numbers.map(|n| n.name(big)).to_vec().put(o);
    }
    numbers.map(|n| 8 * n.bytes()).to_vec().put(o);
    (0..16)
        .filter_map(|n: i64| ProtoType::get(&mut In(&n.to_le_bytes())))
        .map(|t| t.name().to_string())
        .collect::<Vec<_>>()
        .put(o);
}
/// The values of a header, in the order of `WvtStreamHeader`.
fn header(i: &mut In) -> Option<Header> {
    let (fmt, flags, stream_id) = i.get()?;
    let (index, time_ns) = i.get()?;
    let (fc, rate, gain) = i.get()?;
    Some(Header { kind: Kind::Info, fmt, flags, stream_id, count: 0, index, fc, rate, gain, time_ns })
}
