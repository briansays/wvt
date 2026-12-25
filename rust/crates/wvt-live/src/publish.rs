//! Publishes a live stream: the built-in format over TCP (any number of subscribers
//! connect) or over UDP, or the format of a file over ZMQ.
//!
//! The publisher is a lossy reader of the ring, so that a recording does not change. When
//! it falls behind it skips to new samples, and the sample index in the messages tells the
//! subscriber how many it lost.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use wvt_common::num::fmt_g;
use wvt_common::sample_ring::SampleRing;
use wvt_common::{log_error, log_info, log_warn};
use wvt_io::format::SampleFormat;
use wvt_net::format::{StreamFormat, Target};
use wvt_net::tcp::{self, ClientStats, Server};
use wvt_net::wire::{self, Header, Info, Kind};

#[cfg(feature = "zmq")]
use crate::zmq::{self, Opt, Socket};
#[cfg(feature = "zmq")]
use wvt_net::format::SocketType;

/// Messages that a RADIO keeps while the network is slower than the stream: at most 80 MB.
/// Above this it drops messages without an error.
#[cfg(feature = "zmq")]
const SEND_HWM: usize = 10_000;
#[cfg(feature = "zmq")]
const SEND_QUEUE_BYTES: usize = 80 << 20;
/// The UDP socket buffer, if the system allows it.
#[cfg(feature = "zmq")]
const SEND_BUFFER: i32 = 4 << 20;
/// To send the end message at the stop.
const LINGER: Duration = Duration::from_millis(200);
const IDLE_WAIT: Duration = Duration::from_millis(5);
const INFO_PERIOD: Duration = Duration::from_secs(1);
const SKIP_LOG_PERIOD: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub struct PublishConfig {
    /// The built-in format: where to listen, "[host|*]:port" (empty = *:5600), or
    /// "udp://a.b.c.d[:port]", "iface;group[:port]". A format file: "host:port" (empty =
    /// the address in the file).
    pub address: String,
    /// Multicast hops; 1 = the local network.
    pub ttl: u8,
    pub format: StreamFormat,
}

#[derive(Debug, Clone, Default)]
pub struct PublishSource {
    /// The format of the ring.
    pub fmt: SampleFormat,
    pub rate: f64,
    pub fc: f64,
    pub gain: f64,
    pub agc: bool,
    /// For the info message.
    pub info: Info,
}

#[derive(Debug, Clone, Default)]
pub struct Status {
    pub active: bool,
    /// As parsed: "127.0.0.1:5600".
    pub address: String,
    /// Why it stopped by itself.
    pub error: Option<String>,
    pub stream_id: u32,
    /// Data messages sent.
    pub messages: i64,
    pub samples: i64,
    /// Samples not sent: the publisher fell behind, or the socket dropped them.
    pub skipped: i64,
    /// The name of the format; "wvt" for the built-in one.
    pub format: String,
    /// Over the last second.
    pub messages_per_sec: f64,
    pub bytes_per_sec: f64,
    /// The built-in format on TCP, which knows its subscribers.
    pub tcp: bool,
    pub subscribers: Vec<ClientStats>,
}

enum Output {
    Tcp(Server),
    #[cfg(feature = "zmq")]
    Zmq(Socket),
}

#[derive(Default)]
struct State {
    /// (ring position, the center frequency from there on)
    retunes: VecDeque<(i64, f64)>,
    gain: f64,
    agc: bool,
    status: Status,
}

/// A running publisher, for its thread and the callers.
struct Job {
    ring: Arc<SampleRing>,
    src: PublishSource,
    format: StreamFormat,
    active: AtomicBool,
    quit: AtomicBool,
    stop_at: AtomicI64,
    state: Mutex<State>,
}

/// Marks the retunes of the device in the stream, from any thread.
#[derive(Clone)]
pub struct RetuneMark(Arc<Job>);
impl RetuneMark {
    /// The center frequency is `fc` from ring position `pos` on.
    pub fn note(&self, pos: i64, fc: f64) {
        if self.0.active.load(Acquire) {
            self.0.lock().retunes.push_back((pos, fc));
        }
    }
}

#[derive(Default)]
pub struct Publisher {
    /// The run that is active, or the last one.
    job: Option<Arc<Job>>,
    thread: Option<JoinHandle<()>>,
    config: Option<PublishConfig>,
}

impl Publisher {
    /// Starts with the newest sample of the ring; the sample index counts from there.
    pub fn start(&mut self, ring: Arc<SampleRing>, src: PublishSource, cfg: PublishConfig) -> Result<(), String> {
        self.stop();
        let format = cfg.format.clone();
        format.check_publish()?;
        let mut target = format.publish_target(&cfg.address)?;
        if wire::bytes_per_sample(src.fmt) != Some(ring.bytes_per_sample()) {
            return Err("this sample format cannot be published".into());
        }
        if !(src.rate > 0.0) {
            return Err("no sample rate".into());
        }
        if !format.is_builtin() {
            // A value that does not fit (fc in a u16 field) shows now, not after the first message.
            let h = Header { rate: src.rate, fc: src.fc, gain: src.gain, ..Default::default() };
            let zeros = vec![0; ring.bytes_per_sample()];
            format
                .encode(&h, 0, src.fmt, &zeros, &mut Vec::new())
                .map_err(|e| format!("the format '{}': {e}", format.name))?;
        }
        let (output, how) = open(&format, &mut target, cfg.ttl)?;
        if !format.is_builtin() && !format.rate_in_message() && (format.fixed.rate - src.rate).abs() > 1e-6 * src.rate {
            log_warn!(
                "stream",
                "format {}: the subscriber takes the rate {} S/s from [stream] of the file; the device runs at {} S/s",
                format.id,
                fmt_g(format.fixed.rate, 6),
                fmt_g(src.rate, 6)
            );
        }

        let id = stream_id();
        let status = Status {
            address: target.to_string(),
            format: if format.is_builtin() { "wvt".into() } else { format.name.clone() },
            stream_id: id,
            tcp: matches!(output, Output::Tcp(_)),
            ..Default::default()
        };
        log_info!(
            "stream",
            "publishing on {target} with {how}, format {}: stream {id:08x}, {}, {} S/s, {} Hz",
            format.id,
            src.fmt.short(),
            fmt_g(src.rate, 6),
            fmt_g(src.fc, 9)
        );
        let state = State { gain: src.gain, agc: src.agc, status, ..Default::default() };
        let (start, start_ns) = (ring.written(), now_ns());
        let job = Arc::new(Job {
            ring,
            src,
            format,
            active: AtomicBool::new(true),
            quit: AtomicBool::new(false),
            stop_at: AtomicI64::new(0),
            state: Mutex::new(state),
        });
        let worker = job.clone();
        self.thread = Some(std::thread::spawn(move || worker.run(&output, start, start_ns)));
        self.job = Some(job);
        self.config = Some(cfg);
        Ok(())
    }

    /// Sends what is in the ring now, then an end message.
    pub fn stop(&mut self) {
        let (Some(thread), Some(job)) = (self.thread.take(), &self.job) else { return };
        job.stop_at.store(job.ring.written(), Release);
        job.quit.store(true, Release);
        thread.thread().unpark();
        let ended = thread.join();
        job.active.store(false, Release);
        let mut s = job.lock();
        if ended.is_err() {
            s.status.error = Some("internal error: the publisher stopped".into());
        }
        s.status.subscribers.clear();
        let st = &s.status;
        log_info!(
            "stream",
            "stopped publishing on {}: {} samples in {} messages, {} samples skipped",
            st.address,
            st.samples,
            st.messages,
            st.skipped
        );
    }

    pub fn active(&self) -> bool {
        self.job.as_ref().is_some_and(|j| j.active.load(Acquire))
    }
    /// Of the last start.
    pub fn config(&self) -> Option<&PublishConfig> {
        self.config.as_ref()
    }
    pub fn retune_mark(&self) -> Option<RetuneMark> {
        self.job.clone().map(RetuneMark)
    }
    pub fn set_gain(&self, agc: bool, db: f64) {
        if let Some(j) = &self.job {
            let mut s = j.lock();
            (s.agc, s.gain) = (agc, db);
        }
    }
    pub fn status(&self) -> Status {
        self.job
            .as_ref()
            .map_or_else(Status::default, |j| Status { active: j.active.load(Acquire), ..j.lock().status.clone() })
    }
}
impl Drop for Publisher {
    fn drop(&mut self) {
        self.stop();
    }
}

/// A random number that is not 0.
fn stream_id() -> u32 {
    use std::hash::{BuildHasher, Hasher, RandomState};
    std::iter::repeat_with(|| RandomState::new().build_hasher().finish() as u32).find(|id| *id != 0).unwrap_or(1)
}
fn now_ns() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64)
}

/// Opens the socket; also says how, for the log. A port 0 becomes the real one.
fn open(format: &StreamFormat, target: &mut Target, ttl: u8) -> Result<(Output, String), String> {
    if let Target::Wvt(at) = target {
        let server = Server::listen(at).map_err(|e| {
            if at.any() || e.contains("in use") {
                return e;
            }
            e + " (TCP: the address is where this wvt listens, *:PORT for every interface; subscribers connect to it. \
                 For the UDP stream, write udp://ADDR)"
        })?;
        at.port = server.port();
        return Ok((Output::Tcp(server), format!("TCP (listen {target})")));
    }
    #[cfg(not(feature = "zmq"))]
    {
        let _ = (format, ttl);
        Err("this wvt was built without ZMQ (WVT_WITH_ZMQ): only the built-in format on TCP can be published".into())
    }
    #[cfg(feature = "zmq")]
    {
        let kind = match format.socket {
            SocketType::Dish => zmq::Kind::Radio,
            SocketType::Sub => zmq::Kind::Pub,
            SocketType::Pull => zmq::Kind::Push,
        };
        let radio = kind == zmq::Kind::Radio;
        let multicast = matches!(target, Target::Udp(a) if a.multicast());
        // When the subscriber connects, the publisher binds.
        let bind = !radio && !format.bind;
        let s = Socket::new(kind).map_err(|e| format!("cannot open a ZMQ {} socket: {e}", kind.name()))?;
        let hwm =
            if radio { SEND_HWM } else { (SEND_QUEUE_BYTES / format.publish_max_bytes().max(1)).clamp(16, SEND_HWM) };
        s.set(Opt::SendHwm, hwm as i32);
        s.set(Opt::LingerMs, LINGER.as_millis() as i32);
        if radio {
            s.set(Opt::SendBuffer, SEND_BUFFER);
        }
        if multicast {
            s.set(Opt::MulticastHops, i32::from(ttl.max(1)));
        }
        let endpoint = target.endpoint();
        if bind { s.bind(&endpoint) } else { s.connect(&endpoint) }.map_err(|e| {
            if bind && e.in_use() {
                format!("port {} is in use (another publisher?)", target.port())
            } else {
                format!("cannot {} {target}: {e}", if bind { "listen on" } else { "send to" })
            }
        })?;
        let how = format!(
            "{}{} ({} {endpoint})",
            kind.name(),
            if multicast { " multicast" } else { "" },
            if bind { "bind" } else { "connect" }
        );
        Ok((Output::Zmq(s), how))
    }
}

impl Job {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends one message (a format file with a topic: the topic frame, then the data).
    /// False: the socket dropped it. On TCP each subscriber drops by itself, and
    /// `samples` counts there.
    fn send(&self, out: &Output, message: &[u8], samples: usize) -> Result<bool, String> {
        match out {
            Output::Tcp(server) => {
                server.broadcast(message, samples);
                Ok(true)
            }
            #[cfg(feature = "zmq")]
            Output::Zmq(s) => {
                let f = &self.format;
                let frame =
                    |data: &[u8], group, more| s.send(data, group, more).map_err(|e| format!("send failed: {e}"));
                match f.socket {
                    SocketType::Dish => frame(message, Some(&f.group[..]), false),
                    // A topic that the queue takes is followed by its data frame.
                    SocketType::Sub if !f.topic.is_empty() => {
                        Ok(frame(&f.topic, None, true)? && frame(message, None, false)?)
                    }
                    _ => frame(message, None, false),
                }
            }
        }
    }

    fn run(&self, out: &Output, start: i64, start_ns: u64) {
        if let Err(e) = self.stream(out, start, start_ns) {
            let mut s = self.lock();
            log_error!("stream", "publishing to {} stopped: {e}", s.status.address);
            s.status.error = Some(e);
        }
        self.active.store(false, Release);
    }

    fn stream(&self, out: &Output, start: i64, start_ns: u64) -> Result<(), String> {
        let (ring, src, format) = (&*self.ring, &self.src, &self.format);
        let bps = ring.bytes_per_sample();
        let builtin = format.is_builtin();
        let server = match out {
            Output::Tcp(s) => Some(s),
            #[cfg(feature = "zmq")]
            Output::Zmq(_) => None,
        };
        let max = match (builtin, server) {
            (false, _) => format.publish_max_samples(),
            (true, Some(_)) => tcp::max_samples(src.fmt),
            (true, None) => wire::max_samples(src.fmt),
        } as i64;
        let stream_id = self.lock().status.stream_id;
        let mut h = Header { fmt: src.fmt, rate: src.rate, fc: src.fc, stream_id, ..Default::default() };
        // A new subscriber gets the info message first: the source, the rate and the
        // tuning, before any data.
        let greeting = |h: &Header, pos: i64| {
            let flags = h.flags & !wire::FLAG_RETUNE;
            wire::pack_info(&Header { index: (pos - start) as u64, flags, ..*h }, &src.info)
        };
        let (mut raw, mut packed) = (Vec::new(), Vec::new());
        // Format files: the message counter.
        let mut seq = 0u64;
        let mut retuned = false;
        let mut pos = start;
        let mut next_info = Instant::now();
        let mut rates = Rates::new();

        loop {
            let stopping = self.quit.load(Acquire);
            let written = ring.written();
            let end = if stopping { written.min(self.stop_at.load(Acquire)) } else { written };
            {
                let s = self.lock();
                h.gain = s.gain;
                h.flags = if s.agc { wire::FLAG_AGC } else { 0 };
            }
            let now = Instant::now();
            if builtin && now >= next_info {
                self.send(out, &greeting(&h, pos), 0)?;
                next_info = now + INFO_PERIOD;
            }
            rates.update(self, server, now);

            let skip_to = |pos: &mut i64, to: i64| {
                if to > *pos {
                    self.lock().status.skipped += to - *pos;
                    *pos = to;
                }
            };
            // Far behind: the ring overwrites these samples soon. Keep a quarter of the
            // ring, so that the reads that follow succeed.
            if written - pos > ring.capacity() * 3 / 4 {
                skip_to(&mut pos, written - ring.capacity() / 4);
            }
            if pos >= end {
                if stopping {
                    break;
                }
                match server {
                    Some(s) => s.poll(IDLE_WAIT, &|| greeting(&h, pos)),
                    None => std::thread::park_timeout(IDLE_WAIT),
                }
                continue;
            }

            let mut n = max.min(end - pos);
            {
                let mut s = self.lock();
                while let Some(&(at, fc)) = s.retunes.front() {
                    if at > pos {
                        n = n.min(at - pos); // a message does not cross a retune
                        break;
                    }
                    h.fc = fc;
                    retuned = true;
                    s.retunes.pop_front();
                }
            }
            h.kind = Kind::Data;
            h.count = n as u32;
            h.index = (pos - start) as u64;
            h.time_ns = start_ns + ((pos - start) as f64 / src.rate * 1e9) as u64;
            if retuned {
                h.flags |= wire::FLAG_RETUNE;
            }
            let bytes = n as usize * bps;
            if builtin {
                packed.resize(wire::HEADER_BYTES + bytes, 0);
                if !ring.read(pos, &mut packed[wire::HEADER_BYTES..]) {
                    skip_to(&mut pos, ring.written()); // overwritten during the copy
                    continue;
                }
                packed[..wire::HEADER_BYTES].copy_from_slice(&wire::pack_header(&h));
            } else {
                raw.resize(bytes, 0);
                if !ring.read(pos, &mut raw) {
                    skip_to(&mut pos, ring.written());
                    continue;
                }
                format.encode(&h, seq, src.fmt, &raw, &mut packed)?;
                seq += 1; // also for a dropped message: the subscriber counts it as lost
            }
            let sent = self.send(out, &packed, n as usize)?;
            if let Some(s) = server {
                s.poll(Duration::ZERO, &|| greeting(&h, pos));
            }
            retuned = false;
            pos += n;
            let mut s = self.lock();
            let st = &mut s.status;
            if sent {
                st.messages += 1;
                st.samples += n;
                rates.bytes += packed.len() as i64;
            } else {
                st.skipped += n;
            }
        }

        if builtin {
            h.kind = Kind::Data;
            h.count = 0;
            h.index = (pos - start) as u64;
            h.flags |= wire::FLAG_END;
            self.send(out, &wire::pack_header(&h), 0)?;
        }
        if let Some(s) = server {
            s.flush(LINGER, &|| greeting(&h, pos));
        }
        Ok(())
    }
}

/// The numbers of the last second, and the log line about skipped samples.
struct Rates {
    since: Instant,
    messages: i64,
    bytes: i64,
    bytes_then: i64,
    subscribers: usize,
    skipped_logged: i64,
    last_log: Option<Instant>,
}
impl Rates {
    fn new() -> Rates {
        let since = Instant::now();
        Rates { since, messages: 0, bytes: 0, bytes_then: 0, subscribers: 0, skipped_logged: 0, last_log: None }
    }
    fn update(&mut self, job: &Job, server: Option<&Server>, now: Instant) {
        let dt = (now - self.since).as_secs_f64();
        if dt >= 1.0 {
            let clients = server.map(Server::clients);
            let mut s = job.lock();
            let st = &mut s.status;
            st.messages_per_sec = (st.messages - self.messages) as f64 / dt;
            st.bytes_per_sec = (self.bytes - self.bytes_then) as f64 / dt;
            (self.messages, self.bytes_then, self.since) = (st.messages, self.bytes, now);
            if let Some(c) = clients {
                if c.len() != self.subscribers {
                    self.subscribers = c.len();
                    let s = if c.len() == 1 { "" } else { "s" };
                    log_info!("stream", "{} subscriber{s} on {}", c.len(), st.address);
                }
                st.subscribers = c;
            }
        }
        let skipped = job.lock().status.skipped;
        if skipped != self.skipped_logged && self.last_log.is_none_or(|t| now - t >= SKIP_LOG_PERIOD) {
            let new = skipped - self.skipped_logged;
            log_warn!("stream", "publisher fell behind: {new} samples not sent since the last report");
            self.skipped_logged = skipped;
            self.last_log = Some(now);
        }
    }
}
