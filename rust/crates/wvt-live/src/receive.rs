//! Receives a network stream and delivers it like a device: the built-in format from the
//! publisher of another wvt (TCP, or RADIO and DISH on UDP), or the messages of another
//! tool as a format file describes them.
//!
//! The source sets the frequency, the rate, the format and the gain; the stream is one
//! way, so this device cannot change them. It opens when the first data message arrives,
//! because the live engine needs the rate and the format before it starts.
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bstr::BString;
use wvt_common::num::{fmt_g, fmt_si};
use wvt_common::{log_debug, log_info, log_warn};
use wvt_io::format::SampleFormat;
use wvt_net::format::{CounterEvent, MessageCounter, StreamFormat, Target};
use wvt_net::tcp::{Client, Endpoint};
use wvt_net::wire::{self, Event, Header, Info, Kind, Message, Tracker};

use crate::device::{AtomicF64, Device, GainRange, Sink, StreamConfig};
#[cfg(feature = "zmq")]
use crate::zmq::{self, Opt, Socket};
#[cfg(feature = "zmq")]
use wvt_net::format::SocketType;

/// Messages queued in libzmq, at most, and about the bytes of them.
#[cfg(feature = "zmq")]
const RECEIVE_HWM: usize = 20_000;
#[cfg(feature = "zmq")]
const RECEIVE_MEMORY: usize = 160 << 20;
/// The socket buffer, if the system allows it.
#[cfg(feature = "zmq")]
const RECEIVE_BUFFER: i32 = 8 << 20;
const RECEIVE_TIMEOUT: Duration = Duration::from_millis(100);
/// For the first data message.
const OPEN_WAIT: Duration = Duration::from_secs(3);
/// No message for this long: "waiting for the source".
const QUIET: Duration = Duration::from_secs(2);
const BAD_LOG_PERIOD: Duration = Duration::from_secs(5);
/// TCP: the publisher must answer in this time.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// TCP: the wait between tries.
const RECONNECT_MIN: Duration = Duration::from_millis(250);
const RECONNECT_MAX: Duration = Duration::from_secs(5);

#[derive(Default)]
struct State {
    info: Info,
    /// The stream of `info`.
    info_id: u32,
    fatal: Option<String>,
}

/// What the receiving thread and the callers share.
struct Shared {
    format: StreamFormat,
    /// The address, for messages.
    address: String,
    tcp: bool,
    fc: AtomicF64,
    gain: AtomicF64,
    running: AtomicBool,
    quit: AtomicBool,
    reconnecting: AtomicBool,
    last_message: Mutex<Instant>,
    state: Mutex<State>,
}
impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn touch(&self) {
        *self.last_message.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }
    fn note_info(&self, m: &Message) {
        let mut s = self.lock();
        let d = &m.info.description;
        if !d.is_empty() && *d != s.info.description {
            log_info!("zmq", "the source is {d} ({})", m.info.driver);
        }
        s.info = m.info.clone();
        s.info_id = m.h.stream_id;
    }
}

/// The connection to the source.
enum Link {
    Tcp {
        to: Endpoint,
        client: Option<Client>,
        next_try: Instant,
        backoff: Duration,
    },
    #[cfg(feature = "zmq")]
    Zmq(Socket),
}
/// The result of one wait for a message.
enum Got {
    Message,
    Nothing,
    /// A message without the frame of the format, and why.
    #[cfg_attr(not(feature = "zmq"), allow(dead_code))]
    Bad(String),
    /// TCP while the device opens: the connection ended.
    Ended(String),
}

struct Receiver {
    shared: Arc<Shared>,
    link: Link,
    /// Of the samples that the device delivers.
    fmt: SampleFormat,
    rate: f64,
    /// The first data message: `start` delivers it.
    first: Vec<u8>,
}

pub struct NetworkDevice {
    shared: Arc<Shared>,
    fmt: SampleFormat,
    rate: f64,
    /// While the device does not run.
    receiver: Mutex<Option<Receiver>>,
    thread: Mutex<Option<JoinHandle<Receiver>>>,
}

impl NetworkDevice {
    /// Connects, and waits for the first data message.
    pub fn open(cfg: &StreamConfig) -> Result<NetworkDevice, String> {
        let format = cfg.format.clone();
        let target = format.subscribe_target(&cfg.args)?;
        let link = match &target {
            Target::Wvt(to) => connect(to)?,
            #[cfg(feature = "zmq")]
            _ => Link::Zmq(open_zmq(&format, &target)?),
            #[cfg(not(feature = "zmq"))]
            _ => {
                return Err("this wvt was built without ZMQ (WVT_WITH_ZMQ): it receives only the built-in format on \
                            TCP (the publisher's host:port)"
                    .into())
            }
        };
        let shared = Arc::new(Shared {
            format,
            address: target.to_string(),
            tcp: matches!(link, Link::Tcp { .. }),
            fc: AtomicF64::default(),
            gain: AtomicF64::default(),
            running: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            reconnecting: AtomicBool::new(false),
            last_message: Mutex::new(Instant::now()),
            state: Mutex::default(),
        });
        let mut r = Receiver { shared: shared.clone(), link, fmt: SampleFormat::Ci16, rate: 0.0, first: Vec::new() };
        r.wait_first(&target)?;
        Ok(NetworkDevice { shared, fmt: r.fmt, rate: r.rate, receiver: Mutex::new(Some(r)), thread: Mutex::default() })
    }
}

/// The publisher may start at the same time: tries for the time that a stream has to start.
fn connect(to: &Endpoint) -> Result<Link, String> {
    let until = Instant::now() + OPEN_WAIT;
    let client = loop {
        match Client::connect(to, CONNECT_TIMEOUT) {
            Ok(c) => break c,
            Err(e) if e.refused && Instant::now() < until => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(e.text + " (is the source publishing on this address?)"),
        }
    };
    log_info!("zmq", "connected to {to} (TCP), waiting for the source");
    Ok(Link::Tcp { to: to.clone(), client: Some(client), next_try: Instant::now(), backoff: RECONNECT_MIN })
}

#[cfg(feature = "zmq")]
fn open_zmq(format: &StreamFormat, target: &Target) -> Result<Socket, String> {
    let kind = match format.socket {
        SocketType::Dish => zmq::Kind::Dish,
        SocketType::Sub => zmq::Kind::Sub,
        SocketType::Pull => zmq::Kind::Pull,
    };
    let s = Socket::new(kind).map_err(|e| format!("cannot open a ZMQ {} socket: {e}", kind.name()))?;
    s.set(Opt::LingerMs, 0);
    s.set(Opt::ReceiveHwm, (RECEIVE_MEMORY / format.max_bytes.max(1)).clamp(16, RECEIVE_HWM) as i32);
    s.set(Opt::ReceiveBuffer, RECEIVE_BUFFER);
    s.set(Opt::ReceiveTimeoutMs, RECEIVE_TIMEOUT.as_millis() as i32);
    if !format.is_builtin() {
        s.set_max_message(format.max_bytes);
    }
    let multicast = matches!(target, Target::Udp(a) if a.multicast());
    if multicast {
        s.set(Opt::MulticastLoop, 1); // a source on this computer
    }
    if format.socket == SocketType::Sub {
        s.subscribe(&format.topic);
    }

    let endpoint = target.endpoint();
    let in_use = || format!("port {} is in use (another subscriber?)", target.port());
    let not_here = || {
        format!("{target} is not an address of this computer: type an address of this computer, and send to it from the source")
    };
    // A multicast group allows more subscribers on the port, so only unicast is tested.
    if let Target::Udp(a) = target {
        if !multicast {
            use std::io::ErrorKind::*;
            match probe_bind(a.ip, a.port).err().map(|e| e.kind()) {
                // PermissionDenied: Windows, when an exclusive socket has the port.
                Some(AddrInUse) => return Err(in_use()),
                #[cfg(windows)]
                Some(PermissionDenied) => return Err(in_use()),
                Some(AddrNotAvailable) => return Err(not_here()),
                // libzmq will try, and tell.
                _ => {}
            }
        }
    }
    if format.bind { s.bind(&endpoint) } else { s.connect(&endpoint) }.map_err(|e| {
        if e.in_use() {
            in_use()
        } else if e.not_available() && format.bind && !multicast {
            not_here()
        } else {
            format!("cannot {} {endpoint}: {e}", if format.bind { "receive on" } else { "connect to" })
        }
    })?;
    if kind == zmq::Kind::Dish {
        s.join(&format.group).map_err(|e| format!("cannot join the stream group: {e}"))?;
    }
    log_info!(
        "zmq",
        "{} {endpoint}{} with {}, format {}, waiting for the source",
        if format.bind { "receiving on" } else { "connected to" },
        if multicast { " (multicast)" } else { "" },
        kind.name(),
        format.id
    );
    Ok(s)
}

/// libzmq binds a `udp://` endpoint later, on its own thread, and never reports an error of
/// that; it also allows a second socket on the port. So this binds a plain UDP socket first.
#[cfg(feature = "zmq")]
fn probe_bind(ip: [u8; 4], port: u16) -> std::io::Result<()> {
    #[cfg(not(windows))]
    {
        std::net::UdpSocket::bind((std::net::Ipv4Addr::from(ip), port)).map(drop)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Networking::WinSock as ws;
        // std starts Winsock with its first socket.
        std::net::UdpSocket::bind(("127.0.0.1", 0)).map(drop)?;
        // SAFETY: plain Winsock calls with values that live during each call; the socket is
        // closed on every way out.
        unsafe {
            let s = ws::socket(i32::from(ws::AF_INET), ws::SOCK_DGRAM, ws::IPPROTO_UDP);
            if s == ws::INVALID_SOCKET {
                return Ok(()); // cannot test
            }
            // Without this, Windows lets a second socket bind the port.
            let on = 1i32;
            ws::setsockopt(s, ws::SOL_SOCKET, ws::SO_EXCLUSIVEADDRUSE, (&raw const on).cast(), 4);
            let mut a: ws::SOCKADDR_IN = std::mem::zeroed();
            a.sin_family = ws::AF_INET;
            a.sin_port = port.to_be();
            a.sin_addr.S_un.S_addr = u32::from_ne_bytes(ip);
            let rc = ws::bind(s, (&raw const a).cast(), size_of::<ws::SOCKADDR_IN>() as i32);
            let r = if rc == 0 { Ok(()) } else { Err(std::io::Error::from_raw_os_error(ws::WSAGetLastError())) };
            ws::closesocket(s);
            r
        }
    }
}

impl Receiver {
    /// Puts the next message of the source in `out`. `reconnect`: a lost TCP connection
    /// is tried again.
    fn receive(&mut self, out: &mut Vec<u8>, reconnect: bool) -> Got {
        let shared = &self.shared;
        match &mut self.link {
            #[cfg(feature = "zmq")]
            Link::Zmq(s) => {
                let want = shared.format.frame;
                let (mut frames, mut got) = (0, false);
                // All the frames are read; the one of the format (or the last) is kept.
                loop {
                    let more = s.receive(|data| {
                        frames += 1;
                        if want.is_none_or(|w| w == frames) {
                            out.clear();
                            out.extend_from_slice(data);
                            got = true;
                        }
                    });
                    match more {
                        Some(true) => {}
                        None if frames == 0 => return Got::Nothing,
                        _ => break,
                    }
                }
                if got {
                    return Got::Message;
                }
                Got::Bad(format!("the message has {frames} frames; the format reads frame {}", want.unwrap_or(0)))
            }
            Link::Tcp { to, client, next_try, backoff } => {
                let c = match client {
                    Some(c) => c,
                    None => {
                        let now = Instant::now();
                        if now < *next_try {
                            std::thread::sleep((*next_try - now).min(RECEIVE_TIMEOUT));
                            return Got::Nothing;
                        }
                        match Client::connect(to, CONNECT_TIMEOUT) {
                            Ok(c) => {
                                log_info!("zmq", "connected to {to} again");
                                *backoff = RECONNECT_MIN;
                                shared.reconnecting.store(false, Relaxed);
                                client.insert(c)
                            }
                            Err(e) => {
                                *backoff = (*backoff * 2).min(RECONNECT_MAX);
                                *next_try = Instant::now() + *backoff;
                                log_debug!("zmq", "{}; trying again in {} s", e.text, fmt_g(backoff.as_secs_f64(), 2));
                                return Got::Nothing;
                            }
                        }
                    }
                };
                match c.receive(out, RECEIVE_TIMEOUT) {
                    Ok(true) => Got::Message,
                    Ok(false) => Got::Nothing,
                    Err(why) => {
                        *client = None;
                        if !reconnect {
                            return Got::Ended(why);
                        }
                        log_warn!("zmq", "the connection to {to} ended ({why}): reconnecting");
                        shared.reconnecting.store(true, Relaxed);
                        *backoff = RECONNECT_MIN;
                        *next_try = Instant::now() + *backoff;
                        Got::Nothing
                    }
                }
            }
        }
    }

    /// Waits for the first data message: it has the rate and the format.
    fn wait_first(&mut self, target: &Target) -> Result<(), String> {
        let shared = self.shared.clone();
        let format = &shared.format;
        let address = &shared.address;
        let (mut buf, mut scratch) = (Vec::new(), Vec::new());
        let (mut bad, mut last) = (0i64, String::new());
        let end = Instant::now() + OPEN_WAIT;
        while Instant::now() < end {
            match self.receive(&mut buf, false) {
                Got::Message => {}
                Got::Nothing => continue,
                Got::Ended(why) => return Err(format!("the connection to {address} ended: {why}")),
                Got::Bad(why) => {
                    bad += 1;
                    last = why;
                    continue;
                }
            }
            let m = match format.decode(&buf, &mut scratch) {
                Ok(d) => d.message,
                Err(why) => {
                    bad += 1;
                    last = why;
                    continue;
                }
            };
            let h = m.h;
            if h.kind == Kind::Info {
                shared.note_info(&m);
            } else if h.flags & wire::FLAG_END == 0 {
                self.first.clone_from(&buf);
                (self.fmt, self.rate) = (h.fmt, h.rate);
                shared.touch();
                shared.fc.set(h.fc);
                shared.gain.set(h.gain);
                let mut s = shared.lock();
                if s.info_id != h.stream_id {
                    s.info = Info::default(); // of an older stream
                    s.info_id = 0;
                }
                log_info!(
                    "zmq",
                    "stream {:08x} from the source: {}, {}, {}",
                    h.stream_id,
                    h.fmt.short(),
                    fmt_si(h.rate, "S/s", 6),
                    fmt_si(h.fc, "Hz", 9)
                );
                return Ok(());
            }
        }
        let sec = OPEN_WAIT.as_secs();
        let endpoint = target.endpoint();
        Err(if bad > 0 {
            format!("{bad} messages arrived on {address}, but none is of the format {} (last: {last})", format.name)
        } else if shared.tcp {
            format!("connected to {address}, but no data in {sec} s (is the source running?)")
        } else if format.is_builtin() {
            let hint = if matches!(target, Target::Udp(a) if a.multicast()) {
                " Does the network pass multicast?"
            } else {
                ""
            };
            format!("no stream on {address} in {sec} s (is the source publishing to this address?{hint})")
        } else if format.bind {
            format!(
                "no message on {endpoint} in {sec} s (format {}; is the source sending to this address?)",
                format.name
            )
        } else {
            format!(
                "no message from {endpoint} in {sec} s (format {}; is the source sending on this address? libzmq \
                 connects in the background, so a wrong address shows only as no message)",
                format.name
            )
        })
    }

    fn run(mut self, sink: Box<dyn Sink>) -> Receiver {
        let shared = self.shared.clone();
        let format = &shared.format;
        let counter = MessageCounter::new(format.seq_bits().unwrap_or(64));
        let mut d = Delivery {
            shared: &shared,
            sink,
            fmt: self.fmt,
            rate: self.rate,
            tracker: Tracker::default(),
            counter,
            late: 0,
        };
        let (mut bad, mut bad_logged, mut last_log) = (0i64, 0i64, None::<Instant>);
        let mut buf = std::mem::take(&mut self.first);
        let mut scratch = Vec::new();
        let mut have = !buf.is_empty();
        shared.touch();
        while !shared.quit.load(Relaxed) {
            let mut why = None;
            if !std::mem::take(&mut have) {
                match self.receive(&mut buf, true) {
                    Got::Message => {}
                    Got::Nothing => continue,
                    Got::Bad(e) | Got::Ended(e) => why = Some(e),
                }
            }
            shared.touch();
            let decoded = match why {
                Some(e) => Err(e),
                None => format.decode(&buf, &mut scratch),
            };
            let why = match decoded {
                Ok(m) => {
                    let end = if format.is_builtin() {
                        d.builtin(&m.message)
                    } else {
                        d.file(&m.message, m.has_index, m.seq)
                    };
                    if end.is_break() {
                        break;
                    }
                    continue;
                }
                Err(e) => e,
            };
            bad += 1;
            if last_log.is_none_or(|t| t.elapsed() >= BAD_LOG_PERIOD) {
                log_warn!(
                    "zmq",
                    "{} messages on {} that are not of the format {} were ignored (last: {why})",
                    bad - bad_logged,
                    shared.address,
                    format.name
                );
                bad_logged = bad;
                last_log = Some(Instant::now());
            }
        }
        if d.late > 0 {
            log_debug!("zmq", "{} late or repeated messages dropped", d.late);
        }
        self
    }
}

/// The messages of a running device, and what they say about losses.
struct Delivery<'a> {
    shared: &'a Shared,
    sink: Box<dyn Sink>,
    fmt: SampleFormat,
    rate: f64,
    tracker: Tracker,
    counter: MessageCounter,
    late: i64,
}
const LOSS: &str = "network loss";
const RESTART: &str = "the source started again";
impl Delivery<'_> {
    fn end(&self, why: String) -> ControlFlow<()> {
        log_info!("zmq", "{why}");
        self.shared.lock().fatal = Some(why);
        ControlFlow::Break(())
    }
    /// The live engine cannot follow another rate or format.
    fn changed(&self, h: &Header) -> ControlFlow<()> {
        let what =
            if h.rate != self.rate { format!("rate ({})", fmt_si(h.rate, "S/s", 6)) } else { "sample format".into() };
        self.end(format!("the source started again with another {what}: click Start again"))
    }

    /// A message of the built-in format.
    fn builtin(&mut self, m: &Message) -> ControlFlow<()> {
        let h = &m.h;
        let other = self.tracker.stream_id().is_some_and(|id| id != h.stream_id);
        if h.kind == Kind::Info {
            if !other {
                self.shared.note_info(m);
            }
            return ControlFlow::Continue(());
        }
        if h.flags & wire::FLAG_END != 0 {
            if other {
                return ControlFlow::Continue(()); // an old stream
            }
            return self.end("the source stopped publishing".into());
        }
        match self.tracker.next(h) {
            Event::Late => {
                self.late += 1;
                return ControlFlow::Continue(());
            }
            Event::NewStream => {
                if h.rate != self.rate || h.fmt != self.fmt {
                    return self.changed(h);
                }
                log_info!("zmq", "{RESTART} (stream {:08x})", h.stream_id);
                self.sink.gap(None, RESTART);
            }
            Event::Lost(n) => self.sink.gap(i64::try_from(n).ok(), LOSS),
            Event::First | Event::InOrder => {}
        }
        self.deliver(m);
        ControlFlow::Continue(())
    }

    /// A message of a format file. The loss comes from the sample index or the message
    /// counter, if the format has one.
    fn file(&mut self, m: &Message, has_index: bool, seq: Option<u64>) -> ControlFlow<()> {
        let h = &m.h;
        if h.rate != self.rate {
            return self.changed(h);
        }
        let mut restarted = None;
        if has_index {
            match self.tracker.next(h) {
                Event::Late => {
                    // Far back (more than 1 s of samples): the source started again.
                    let back = self.tracker.expected().unwrap_or(0).wrapping_sub(h.index);
                    if back as f64 <= self.rate {
                        self.late += 1;
                        return ControlFlow::Continue(());
                    }
                    self.tracker.reset();
                    self.tracker.next(h);
                    restarted = Some("sample index");
                }
                Event::Lost(n) => self.sink.gap(i64::try_from(n).ok(), LOSS),
                Event::First | Event::InOrder | Event::NewStream => {}
            }
        } else if let Some(seq) = seq {
            match self.counter.next(seq) {
                CounterEvent::Late => {
                    self.late += 1;
                    return ControlFlow::Continue(());
                }
                CounterEvent::Restart => restarted = Some("message counter"),
                // The counter counts messages: the samples lost are an estimate.
                CounterEvent::Lost(n) => {
                    self.sink.gap(n.checked_mul(h.count.into()).and_then(|n| i64::try_from(n).ok()), LOSS);
                }
                CounterEvent::First | CounterEvent::InOrder => {}
            }
        }
        if let Some(what) = restarted {
            log_info!("zmq", "{RESTART} (the {what} went back)");
            self.sink.gap(None, RESTART);
        }
        self.deliver(m);
        ControlFlow::Continue(())
    }

    fn deliver(&mut self, m: &Message) {
        let h = &m.h;
        let tuned = h.fc != self.shared.fc.get();
        if tuned || h.flags & wire::FLAG_RETUNE != 0 {
            // Before the samples, so that the retune is at the right sample.
            if tuned {
                log_info!("zmq", "the source tuned to {}", fmt_si(h.fc, "Hz", 9));
            }
            self.shared.fc.set(h.fc);
            self.sink.retune(h.fc);
        }
        self.shared.gain.set(h.gain);
        if h.count > 0 {
            self.sink.data(m.samples);
        }
    }
}

impl Device for NetworkDevice {
    fn start(&self, sink: Box<dyn Sink>) -> Result<(), String> {
        self.stop();
        let receiver = self.receiver.lock().unwrap_or_else(PoisonError::into_inner).take();
        let Some(receiver) = receiver else { return Ok(()) };
        self.shared.quit.store(false, Relaxed);
        self.shared.running.store(true, Relaxed);
        *self.thread.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(std::thread::spawn(move || receiver.run(sink)));
        Ok(())
    }
    fn stop(&self) {
        self.shared.quit.store(true, Relaxed);
        let Some(t) = self.thread.lock().unwrap_or_else(PoisonError::into_inner).take() else { return };
        self.shared.running.store(false, Relaxed);
        *self.receiver.lock().unwrap_or_else(PoisonError::into_inner) = t.join().ok();
    }
    fn set_center_freq(&self, _: f64) -> Result<(), String> {
        Err(format!("the source sets the frequency (this wvt receives the stream on {})", self.shared.address))
    }
    fn set_gain(&self, _: bool, _: f64) -> Result<(), String> {
        Err(format!("the source sets the gain (this wvt receives the stream on {})", self.shared.address))
    }
    fn center_freq(&self) -> f64 {
        self.shared.fc.get()
    }
    fn sample_rate(&self) -> f64 {
        self.rate
    }
    fn format(&self) -> SampleFormat {
        self.fmt
    }
    fn gain(&self) -> f64 {
        self.shared.gain.get()
    }
    /// Only to show: the gain of the source.
    fn gain_range(&self) -> GainRange {
        let g = self.gain();
        GainRange { min: g, max: g, step: 0.1, agc: false, ..Default::default() }
    }
    fn description(&self) -> BString {
        let s = &*self.shared;
        if !s.format.is_builtin() {
            return format!("ZMQ {} ({})", s.address, s.format.name).into();
        }
        let mut t = BString::from(format!("{} {}", if s.tcp { "TCP" } else { "ZMQ" }, s.address));
        let source = &s.lock().info.description;
        if !source.is_empty() {
            t.extend_from_slice(b": ");
            t.extend_from_slice(source);
        }
        t
    }
    fn notes(&self) -> Option<String> {
        let s = &*self.shared;
        if !s.running.load(Relaxed) || s.lock().fatal.is_some() {
            return None;
        }
        if s.reconnecting.load(Relaxed) {
            return Some(format!("connection lost: reconnecting to {}", s.address));
        }
        let quiet = s.last_message.lock().unwrap_or_else(PoisonError::into_inner).elapsed();
        (quiet >= QUIET).then(|| format!("waiting for the source: no message for {} s", quiet.as_secs()))
    }
    fn fatal_error(&self) -> Option<String> {
        self.shared.lock().fatal.clone()
    }
    fn marks_retunes(&self) -> bool {
        true
    }
}
impl Drop for NetworkDevice {
    fn drop(&mut self) {
        self.stop();
    }
}
