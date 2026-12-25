//! The TCP transport of the wvt network stream (issue #157). The publisher listens; any
//! number of subscribers connect, from this computer or another network.
//!
//! On a connection the server first sends an 8-byte hello:
//!
//! ```text
//! 0  char[4]  magic "WVTS"
//! 4  u8       transport version (1)
//! 5  u8[3]    reserved: 0 when sent, ignored when read
//! ```
//!
//! then frames: a u32 length (little-endian), then one message of the wire format
//! ([`crate::wire`]). A subscriber gets the info message first, then data from the newest
//! sample. The stream goes one way: the server reads and discards what a client sends,
//! only to see when the client goes away.
//!
//! Each client has its own queue with a byte limit. A client that does not keep up loses
//! whole messages (the sample index shows the gap); it never slows the publisher or the
//! other clients.
use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use socket2::{Domain, SockRef, Socket, Type};
use wvt_common::os::error_text;
use wvt_io::format::SampleFormat;

use crate::wire::{self, digits, parse_ipv4, UdpAddress, DEFAULT_PORT, HEADER_BYTES};

/// The samples of one data message on TCP.
pub const MAX_PAYLOAD: usize = 256 << 10;
pub const MAX_MESSAGE: usize = HEADER_BYTES + MAX_PAYLOAD;
pub const HELLO: [u8; 8] = *b"WVTS\x01\0\0\0";
/// The default queue limit of each client.
pub const QUEUE_BYTES: usize = 64 << 20;
pub const MAX_CLIENTS: usize = 32;
/// The send and receive buffers, if the system allows it.
const SOCKET_BUFFER: usize = 4 << 20;

/// The most samples of a format in one data message on TCP.
pub fn max_samples(f: SampleFormat) -> usize {
    wire::bytes_per_sample(f).map_or(0, |b| MAX_PAYLOAD / b)
}
pub fn check_hello(p: &[u8; 8]) -> Result<(), String> {
    if p[..4] != HELLO[..4] {
        return Err("not a wvt stream (the server did not send the wvt hello)".into());
    }
    if p[4] != HELLO[4] {
        return Err(format!("transport version {} (this wvt reads version {})", p[4], HELLO[4]));
    }
    Ok(())
}

/// The place of the next message in the received bytes `buf`, from `at`: the hello, then
/// frames. `None`: more bytes are needed. A frame of 0 bytes or above `MAX_MESSAGE` is an
/// error: the connection is not a wvt stream, or it is broken.
pub fn next_frame(buf: &[u8], at: &mut usize, hello: &mut bool) -> Result<Option<Range<usize>>, String> {
    let rest = buf.get(*at..).unwrap_or_default();
    let rest = if *hello {
        rest
    } else {
        let Some((first, rest)) = rest.split_first_chunk() else { return Ok(None) };
        check_hello(first)?;
        *hello = true;
        *at += HELLO.len();
        rest
    };
    let Some((len, rest)) = rest.split_first_chunk() else { return Ok(None) };
    let len = u32::from_le_bytes(*len) as usize;
    if len == 0 || len > MAX_MESSAGE {
        return Err(format!("a frame of {len} bytes (at most {MAX_MESSAGE})"));
    }
    if rest.len() < len {
        return Ok(None);
    }
    let start = *at + 4;
    *at = start + len;
    Ok(Some(start..*at))
}

/// Splits the received bytes of a connection into messages ([`next_frame`]).
#[derive(Default)]
pub struct FrameReader {
    buf: Vec<u8>,
    at: usize,
    hello: bool,
}
impl FrameReader {
    pub fn feed(&mut self, p: &[u8]) {
        // Drop what was read before, when it is most of the buffer.
        if self.at > 0 && self.at * 2 >= self.buf.len() {
            self.buf.drain(..self.at);
            self.at = 0;
        }
        self.buf.extend_from_slice(p);
    }
    /// The next message, or `None` when more bytes are needed.
    pub fn next_message(&mut self) -> Result<Option<&[u8]>, String> {
        Ok(next_frame(&self.buf, &mut self.at, &mut self.hello)?.map(|r| &self.buf[r]))
    }
    pub fn got_hello(&self) -> bool {
        self.hello
    }
}

/// "HOST\[:PORT\]" or "\[IPv6\]\[:PORT\]". To listen, the host may be "*" or empty (every
/// interface), and port 0 picks a free port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// A name, IPv4 or IPv6 (without brackets); empty = any (listen).
    pub host: String,
    pub port: u16,
}
impl Default for Endpoint {
    fn default() -> Self {
        Endpoint { host: String::new(), port: DEFAULT_PORT }
    }
}
impl std::fmt::Display for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self.host.as_str() {
            "" => write!(f, "*:{}", self.port),
            h if h.contains(':') => write!(f, "[{h}]:{}", self.port),
            h => write!(f, "{h}:{}", self.port),
        }
    }
}
impl Endpoint {
    pub fn any(&self) -> bool {
        self.host.is_empty()
    }
    pub fn parse(text: &str, listen: bool) -> Result<Endpoint, String> {
        let s = text.trim_matches([' ', '\t']);
        let error = |what: &str| Err(format!("'{s}': {what}"));
        let (host, port) = if let Some(rest) = s.strip_prefix('[') {
            let Some((host, rest)) = rest.split_once(']') else {
                return error("no ] after the IPv6 address");
            };
            let port = match rest.strip_prefix(':') {
                None if rest.is_empty() => None,
                None => return error("expected :PORT after ]"),
                port => port,
            };
            if host.is_empty() && port != Some("") {
                return error("no address in []");
            }
            (host, port)
        } else {
            match s.split_once(':') {
                Some((_, port)) if port.contains(':') => {
                    return error("put an IPv6 address in [], for example [::1]:5600");
                }
                Some((host, port)) => (host, Some(port)),
                None => (s, None),
            }
        };
        if port == Some("") {
            return error("no port after :");
        }
        let host = if host == "*" { "" } else { host };
        // All digits and dots: an IPv4 address, not a host name (10.0.0.300).
        let numeric = !host.is_empty() && host.bytes().all(|c| c.is_ascii_digit() || c == b'.');
        if numeric && parse_ipv4(host).is_none() {
            return error(&format!("{host} is not an IPv4 address"));
        }
        if host.bytes().any(|c| c <= b' ' || b"/;[]".contains(&c)) {
            return error("not a host name or address");
        }
        if host.is_empty() && !listen {
            return if s.is_empty() {
                Err("no address: HOST:PORT of the publisher".into())
            } else {
                error("no host (HOST:PORT of the publisher)")
            };
        }
        let port = match port.map(|p| digits(p, 5).and_then(|p| u16::try_from(p).ok())) {
            None => DEFAULT_PORT,
            Some(Some(p)) if p > 0 || listen => p,
            Some(_) => return error("the port must be 1 to 65535"),
        };
        Ok(Endpoint { host: host.into(), port })
    }
    /// The addresses of the host.
    fn resolve(&self) -> Result<Vec<SocketAddr>, String> {
        if self.any() {
            return Ok(vec![(Ipv6Addr::UNSPECIFIED, self.port).into(), (Ipv4Addr::UNSPECIFIED, self.port).into()]);
        }
        let all = (self.host.as_str(), self.port).to_socket_addrs().map_err(|e| {
            let e = e.to_string();
            e.strip_prefix("failed to lookup address information: ").unwrap_or(&e).to_string()
        })?;
        Ok(all.collect())
    }
}

/// A UDP address of the built-in format: "udp://...", "iface;group", or a multicast
/// group. Gives it without the scheme.
pub(crate) fn udp_address(s: &str) -> Option<&str> {
    let group = || s.contains(';') || UdpAddress::parse(s).is_ok_and(|a| a.multicast());
    s.strip_prefix("udp://").or_else(|| group().then_some(s))
}
fn without_tcp(s: &str) -> &str {
    s.strip_prefix("tcp://").unwrap_or(s)
}

/// zmq.address, the address of the built-in format: the publisher's "host\[:port\]"
/// (TCP), or "udp://a.b.c.d\[:port\]" / "\[iface;\]group\[:port\]" (UDP).
pub fn check_builtin_address(s: &str) -> Result<(), String> {
    match udp_address(s) {
        Some(s) => UdpAddress::parse(s).map(drop),
        None => Endpoint::parse(without_tcp(s), false).map(drop),
    }
}
/// Where the publisher of the built-in format listens by default, from zmq.address:
/// "*:PORT" with its port (5600 when empty); a UDP address as it is.
pub fn default_publish_address(zmq_address: &str) -> String {
    if !zmq_address.is_empty() && udp_address(zmq_address).is_some() {
        return zmq_address.into();
    }
    let port = Endpoint::parse(without_tcp(zmq_address), true).map_or(DEFAULT_PORT, |e| e.port);
    format!("*:{port}")
}

fn would_block(e: &std::io::Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted | ErrorKind::TimedOut)
}
/// No Nagle delay (the messages are already large), and big buffers.
fn tune(s: &TcpStream) {
    let r = SockRef::from(s);
    let _ = s.set_nodelay(true);
    let _ = r.set_send_buffer_size(SOCKET_BUFFER);
    let _ = r.set_recv_buffer_size(SOCKET_BUFFER);
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ClientStats {
    /// "a.b.c.d:port".
    pub peer: String,
    pub queued_bytes: usize,
    /// Messages sent (queued in full).
    pub messages: i64,
    /// Lost, because its queue was full.
    pub dropped_messages: i64,
    pub dropped_samples: i64,
    /// Connected for (s).
    pub seconds: f64,
}

struct Conn {
    stream: Arc<TcpStream>,
    since: Instant,
    queue: VecDeque<Arc<[u8]>>,
    /// Bytes of the first message in the queue that were sent.
    sent: usize,
    queued: usize,
    dead: bool,
    stats: ClientStats,
}
impl Conn {
    fn push(&mut self, frame: Arc<[u8]>) {
        self.queued += frame.len();
        self.queue.push_back(frame);
    }
    fn send(&mut self) {
        while let Some(frame) = self.queue.front().filter(|_| !self.dead) {
            let left = &frame[self.sent..];
            match (&*self.stream).write(&left[..left.len().min(1 << 20)]) {
                Ok(n) => self.sent += n,
                Err(e) => {
                    self.dead = !would_block(&e);
                    return;
                }
            }
            if self.sent == frame.len() {
                self.queued -= frame.len();
                self.queue.pop_front();
                self.sent = 0;
            }
        }
    }
    /// A subscriber sends nothing; reads it away to see a close.
    fn read_away(&mut self) {
        match (&*self.stream).read(&mut [0; 512]) {
            Ok(0) => self.dead = true,
            Ok(_) => {}
            Err(e) => self.dead |= !would_block(&e),
        }
    }
}
fn frame(message: &[u8]) -> Arc<[u8]> {
    [&(message.len() as u32).to_le_bytes(), message].concat().into()
}

/// The server side. One thread calls `broadcast` and `poll` in turns; `clients` may be
/// called from any thread. Dropping it closes the connections.
pub struct Server {
    listener: TcpListener,
    port: u16,
    queue_limit: AtomicUsize,
    accepted: AtomicU64,
    conns: Mutex<Vec<Conn>>,
}
impl Server {
    pub fn listen(at: &Endpoint) -> Result<Server, String> {
        let cannot = |e: &str| format!("cannot listen on {at}: {e}");
        let mut addrs = at.resolve().map_err(|e| cannot(&e))?;
        // Any address: IPv6 first, which also takes IPv4 where the system allows (dual
        // stack); else the first address that works.
        addrs.sort_by_key(|a| !a.is_ipv6());
        let mut last = String::new();
        for a in addrs {
            match Self::bind(a, at.any()) {
                Ok(listener) => {
                    let port = listener.local_addr().map_or(at.port, |a| a.port());
                    let queue_limit = AtomicUsize::new(QUEUE_BYTES);
                    return Ok(Server {
                        listener,
                        port,
                        queue_limit,
                        accepted: AtomicU64::new(0),
                        conns: Mutex::default(),
                    });
                }
                // The other family would only hide it.
                Err(e) if e.kind() == ErrorKind::AddrInUse => {
                    return Err(format!("port {} is in use (another publisher?)", at.port));
                }
                Err(e) => last = error_text(&e),
            }
        }
        Err(cannot(&last))
    }
    fn bind(a: SocketAddr, any: bool) -> std::io::Result<TcpListener> {
        let s = Socket::new(Domain::for_address(a), Type::STREAM, None)?;
        // To start again while old connections close. (On Windows this would share the port.)
        #[cfg(unix)]
        s.set_reuse_address(true)?;
        if a.is_ipv6() && any {
            let _ = s.set_only_v6(false);
        }
        s.bind(&a.into())?;
        s.listen(16)?;
        s.set_nonblocking(true)?;
        Ok(s.into())
    }
    pub fn port(&self) -> u16 {
        self.port
    }
    pub fn set_queue_limit(&self, bytes: usize) {
        self.queue_limit.store(bytes, Relaxed);
    }
    fn conns(&self) -> MutexGuard<'_, Vec<Conn>> {
        self.conns.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues one message for each client. `samples`: the samples in it, for the count
    /// of a client that drops it.
    pub fn broadcast(&self, message: &[u8], samples: usize) {
        let mut conns = self.conns();
        if message.is_empty() || message.len() > MAX_MESSAGE || conns.is_empty() {
            return;
        }
        let frame = frame(message);
        let limit = self.queue_limit.load(Relaxed);
        for c in conns.iter_mut().filter(|c| !c.dead) {
            // The limit applies to the messages that wait; the first message of an empty
            // queue always goes, however large.
            if !c.queue.is_empty() && c.queued + frame.len() > limit {
                c.stats.dropped_messages += 1;
                c.stats.dropped_samples += samples as i64;
                continue;
            }
            c.push(frame.clone());
            c.stats.messages += 1;
            // Now: the poll that follows may wait for other sockets.
            c.send();
        }
    }

    fn accept(&self, conns: &mut Vec<Conn>, greeting: &dyn Fn() -> Vec<u8>) {
        while let Ok((stream, peer)) = self.listener.accept() {
            self.accepted.fetch_add(1, Relaxed);
            if conns.len() >= MAX_CLIENTS || stream.set_nonblocking(true).is_err() {
                continue;
            }
            tune(&stream);
            let mut c = Conn {
                stream: Arc::new(stream),
                since: Instant::now(),
                queue: VecDeque::new(),
                sent: 0,
                queued: 0,
                dead: false,
                stats: ClientStats { peer: peer.to_string(), ..Default::default() },
            };
            c.push(HELLO[..].into());
            let first = greeting();
            if !first.is_empty() && first.len() <= MAX_MESSAGE {
                c.push(frame(&first));
            }
            c.send();
            conns.push(c);
        }
    }

    /// Accepts new clients, sends, and notices closed ones; waits at most `timeout` for
    /// the sockets. `greeting`: the first message of a new client, after the hello.
    pub fn poll(&self, timeout: Duration, greeting: &dyn Fn() -> Vec<u8>) {
        // The streams stay open during the wait.
        let streams: Vec<(Arc<TcpStream>, bool)> =
            self.conns().iter().map(|c| (c.stream.clone(), !c.queue.is_empty())).collect();
        let Some(ready) = crate::poll::wait(&self.listener, &streams, timeout) else { return };
        let mut conns = self.conns();
        // `poll` and `broadcast` run on one thread, so the list did not change.
        for (c, r) in conns.iter_mut().zip(&ready.streams) {
            c.dead |= r.error;
            if !c.dead && r.read {
                c.read_away();
            }
            if r.write {
                c.send();
            }
        }
        if ready.accept {
            self.accept(&mut conns, greeting);
        }
        conns.retain(|c| !c.dead);
    }
    /// Sends the queues until they are empty or `timeout` passed (at the end).
    pub fn flush(&self, timeout: Duration, greeting: &dyn Fn() -> Vec<u8>) {
        let until = Instant::now() + timeout;
        while self.conns().iter().any(|c| !c.dead && !c.queue.is_empty()) {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            self.poll(left, greeting);
        }
    }

    pub fn clients(&self) -> Vec<ClientStats> {
        let stats = |c: &Conn| ClientStats {
            queued_bytes: c.queued - c.sent,
            seconds: c.since.elapsed().as_secs_f64(),
            ..c.stats.clone()
        };
        self.conns().iter().filter(|c| !c.dead).map(stats).collect()
    }
    /// Connections since the start, also those that were refused because there were too many.
    pub fn accepted(&self) -> u64 {
        self.accepted.load(Relaxed)
    }
    pub fn client_count(&self) -> usize {
        self.conns().iter().filter(|c| !c.dead).count()
    }
}

/// The subscriber side. Dropping it closes the connection.
pub struct Client {
    stream: TcpStream,
    reader: FrameReader,
    rx: Vec<u8>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectError {
    pub text: String,
    /// Nothing listens there (yet).
    pub refused: bool,
}
impl Client {
    pub fn connect(to: &Endpoint, timeout: Duration) -> Result<Client, ConnectError> {
        let fatal = |text: String| ConnectError { text, refused: false };
        if to.any() {
            return Err(fatal("no host to connect to".into()));
        }
        let addrs = to.resolve().map_err(|e| fatal(format!("cannot find {}: {e}", to.host)))?;
        let until = Instant::now() + timeout;
        let (mut why, mut refused) = (String::from("no address"), false);
        for a in addrs {
            let left = until.saturating_duration_since(Instant::now()).max(Duration::from_millis(1));
            let open = || -> std::io::Result<TcpStream> {
                let s = Socket::new(Domain::for_address(a), Type::STREAM, None)?;
                // Before the connection: the size of the receive window depends on it.
                let _ = s.set_recv_buffer_size(SOCKET_BUFFER);
                s.connect_timeout(&a.into(), left)?;
                Ok(s.into())
            };
            match open() {
                Ok(stream) => {
                    tune(&stream);
                    return Ok(Client { stream, reader: FrameReader::default(), rx: vec![0; 256 << 10] });
                }
                Err(e) => {
                    refused = e.kind() == ErrorKind::ConnectionRefused;
                    why = if e.kind() == ErrorKind::TimedOut { "no answer".into() } else { error_text(&e) };
                }
            }
        }
        Err(ConnectError { text: format!("cannot connect to {to}: {why}"), refused })
    }

    /// Puts the next message in `message`. `false`: none in `timeout` (zero: none has
    /// arrived). `Err`: the server
    /// closed the connection, or it failed.
    pub fn receive(&mut self, message: &mut Vec<u8>, timeout: Duration) -> Result<bool, String> {
        let until = Instant::now() + timeout;
        loop {
            if let Some(m) = self.reader.next_message()? {
                message.clear();
                message.extend_from_slice(m);
                return Ok(true);
            }
            // Also with no time left, this reads what has arrived.
            let left = until.saturating_duration_since(Instant::now());
            let _ = self.stream.set_read_timeout(Some(left.max(Duration::from_millis(1))));
            match self.stream.read(&mut self.rx) {
                Ok(0) if self.reader.got_hello() => return Err("the publisher closed the connection".into()),
                Ok(0) => return Err("the connection closed before the wvt hello (not a wvt publisher?)".into()),
                Ok(n) => self.reader.feed(&self.rx[..n]),
                Err(e) if would_block(&e) => {
                    if left.is_zero() {
                        return Ok(false);
                    }
                }
                Err(e) => return Err(error_text(&e)),
            }
        }
    }
}
