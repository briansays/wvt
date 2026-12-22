//! The wire format of the wvt network stream (issue #96), without a transport: the
//! message header, the stream address, and the tracker of the sample index.
//!
//! On TCP (the default, issue #157, [`crate::tcp`]) each message is one
//! length-prefixed frame. On UDP one ZMQ message is one datagram (RADIO / DISH, group
//! "wvt"). Each message starts with a 64-byte header, all values little-endian:
//!
//! ```text
//!  0  char[4]  magic "WVTZ"
//!  4  u8       version (1)
//!  5  u8       kind: 1 data, 2 info
//!  6  u8       sample format: 1 cu8, 2 ci16, 3 cf32
//!  7  u8       flags: bit 0 AGC, bit 1 retune at the first sample, bit 2 end of stream
//!  8  u32      stream ID, random for each start of the source
//! 12  u32      samples in this message (info: 0)
//! 16  u64      index of the first sample since the start of the stream
//! 24  f64      center frequency, Hz
//! 32  f64      sample rate, S/s
//! 40  f64      gain, dB (BB60: reference level, dBm)
//! 48  u64      time of the first sample, ns since 1970 (UTC); 0 if unknown
//! 56  u8[8]    reserved: 0 when sent, ignored when read
//! ```
//!
//! A data message has the samples after the header. An info message (one each second)
//! has two strings after it: the driver and the device description, each a u16 length
//! and the bytes.
use bstr::BString;
use wvt_io::format::SampleFormat;

pub const HEADER_BYTES: usize = 64;
/// libzmq sends one datagram of at most 8192 bytes, the group name included.
pub const MAX_PAYLOAD: usize = 8000;
/// Each info string is cut to this.
pub const MAX_INFO_TEXT: usize = 1000;
pub const VERSION: u8 = 1;
pub const GROUP: &str = "wvt";
pub const DEFAULT_PORT: u16 = 5600;
const MAGIC: &[u8; 4] = b"WVTZ";

pub const FLAG_AGC: u8 = 1;
pub const FLAG_RETUNE: u8 = 2;
pub const FLAG_END: u8 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Data = 1,
    Info = 2,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Header {
    pub kind: Kind,
    pub fmt: SampleFormat,
    pub flags: u8,
    pub stream_id: u32,
    /// Samples in the message.
    pub count: u32,
    /// Of the first sample.
    pub index: u64,
    pub fc: f64,
    pub rate: f64,
    pub gain: f64,
    pub time_ns: u64,
}
impl Default for Header {
    fn default() -> Self {
        Header {
            kind: Kind::Data,
            fmt: SampleFormat::Ci16,
            flags: 0,
            stream_id: 0,
            count: 0,
            index: 0,
            fc: 0.0,
            rate: 0.0,
            gain: 0.0,
            time_ns: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Info {
    pub driver: BString,
    pub description: BString,
}

/// A received message.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Message<'a> {
    pub h: Header,
    pub samples: &'a [u8],
    /// Info messages only.
    pub info: Info,
}

/// The bytes of one sample of a format that the stream carries (the native formats of
/// the devices).
pub fn bytes_per_sample(f: SampleFormat) -> Option<usize> {
    format_code(f).map(|_| f.bytes())
}
/// The most samples of a format in one datagram.
pub fn max_samples(f: SampleFormat) -> usize {
    bytes_per_sample(f).map_or(0, |b| MAX_PAYLOAD / b)
}
fn format_code(f: SampleFormat) -> Option<u8> {
    match f {
        SampleFormat::Cu8 => Some(1),
        SampleFormat::Ci16 => Some(2),
        SampleFormat::Cf32 => Some(3),
        _ => None,
    }
}

/// The header as bytes. The samples (`h.count` of them) go after it.
pub fn pack_header(h: &Header) -> [u8; HEADER_BYTES] {
    let mut out = [0; HEADER_BYTES];
    out[..4].copy_from_slice(MAGIC);
    out[4..8].copy_from_slice(&[VERSION, h.kind as u8, format_code(h.fmt).unwrap_or(0), h.flags]);
    out[8..12].copy_from_slice(&h.stream_id.to_le_bytes());
    out[12..16].copy_from_slice(&h.count.to_le_bytes());
    out[16..24].copy_from_slice(&h.index.to_le_bytes());
    out[24..32].copy_from_slice(&h.fc.to_le_bytes());
    out[32..40].copy_from_slice(&h.rate.to_le_bytes());
    out[40..48].copy_from_slice(&h.gain.to_le_bytes());
    out[48..56].copy_from_slice(&h.time_ns.to_le_bytes());
    out
}

/// A complete info message.
pub fn pack_info(h: &Header, info: &Info) -> Vec<u8> {
    let mut out = pack_header(&Header { kind: Kind::Info, count: 0, ..*h }).to_vec();
    for s in [&info.driver, &info.description] {
        // Not cut in the middle of a UTF-8 character.
        let mut n = s.len().min(MAX_INFO_TEXT);
        while n > 0 && n < s.len() && s[n] & 0xc0 == 0x80 {
            n -= 1;
        }
        out.extend_from_slice(&(n as u16).to_le_bytes());
        out.extend_from_slice(&s[..n]);
    }
    out
}

/// The `N` bytes at `at`, which are there.
pub(crate) fn bytes<const N: usize>(p: &[u8], at: usize) -> [u8; N] {
    std::array::from_fn(|i| p[at + i])
}

/// The checks of the values that every format gives.
pub(crate) fn check_values(h: &Header) -> Result<(), &'static str> {
    if !(h.rate > 0.0 && h.rate <= 1e10) {
        return Err("bad sample rate");
    }
    if !(0.0..=1e12).contains(&h.fc) {
        return Err("bad center frequency");
    }
    if !(h.gain.abs() <= 1000.0) {
        return Err("bad gain");
    }
    Ok(())
}

/// Checks and reads a message. `Err`: the reason.
pub fn parse(p: &[u8]) -> Result<Message<'_>, String> {
    if p.len() < HEADER_BYTES {
        return Err(format!("too short ({} bytes)", p.len()));
    }
    if &p[..4] != MAGIC {
        return Err("not a wvt stream message".into());
    }
    if p[4] != VERSION {
        return Err(format!("version {} (this wvt reads version {VERSION})", p[4]));
    }
    let kind = match p[5] {
        1 => Kind::Data,
        2 => Kind::Info,
        k => return Err(format!("unknown message kind {k}")),
    };
    let fmt = match p[6] {
        1 => SampleFormat::Cu8,
        2 => SampleFormat::Ci16,
        3 => SampleFormat::Cf32,
        c => return Err(format!("unknown sample format {c}")),
    };
    let h = Header {
        kind,
        fmt,
        flags: p[7],
        stream_id: u32::from_le_bytes(bytes(p, 8)),
        count: u32::from_le_bytes(bytes(p, 12)),
        index: u64::from_le_bytes(bytes(p, 16)),
        fc: f64::from_le_bytes(bytes(p, 24)),
        rate: f64::from_le_bytes(bytes(p, 32)),
        gain: f64::from_le_bytes(bytes(p, 40)),
        time_ns: u64::from_le_bytes(bytes(p, 48)),
    };
    check_values(&h)?;
    let body = &p[HEADER_BYTES..];
    if kind == Kind::Data {
        let need = u64::from(h.count) * fmt.bytes() as u64;
        if need != body.len() as u64 {
            return Err(format!("{} samples need {need} bytes, the message has {}", h.count, body.len()));
        }
        return Ok(Message { h, samples: body, info: Info::default() });
    }
    if h.count != 0 {
        return Err("an info message with samples".into());
    }
    let mut rest = body;
    let mut text = || -> Result<BString, String> {
        let (len, after) = rest.split_first_chunk().ok_or("info message cut short")?;
        let len = usize::from(u16::from_le_bytes(*len));
        if len > MAX_INFO_TEXT {
            return Err(format!("info text too long ({len} bytes)"));
        }
        let text = after.get(..len).ok_or("info message cut short")?;
        rest = &after[len..];
        // It goes to the window and the log: no control characters.
        Ok(text.iter().map(|&c| if c < 0x20 || c == 0x7f { b'?' } else { c }).collect::<Vec<u8>>().into())
    };
    let info = Info { driver: text()?, description: text()? };
    if !rest.is_empty() {
        return Err("extra bytes after the info message".into());
    }
    Ok(Message { h, samples: &[], info })
}

/// A UDP address of the stream: "a.b.c.d\[:port\]", or "iface;a.b.c.d\[:port\]" for a
/// multicast group on one interface (the udp:// form of libzmq). Unicast is where the
/// subscriber receives: an address of its computer. Multicast (224.0.0.0 to
/// 239.255.255.255) is the group that both sides use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UdpAddress {
    /// Multicast only; empty = the default interface.
    pub iface: String,
    pub ip: [u8; 4],
    pub port: u16,
}
impl std::fmt::Display for UdpAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        if !self.iface.is_empty() {
            write!(f, "{};", self.iface)?;
        }
        write!(f, "{}:{}", std::net::Ipv4Addr::from(self.ip), self.port)
    }
}
impl UdpAddress {
    pub fn multicast(&self) -> bool {
        self.ip[0] >= 224
    }
    pub fn parse(text: &str) -> Result<UdpAddress, String> {
        let s = trim(text);
        if s.is_empty() {
            return Err("no address".into());
        }
        let (iface, s) = match s.split_once(';') {
            None => ("", s),
            Some((i, _)) if i.is_empty() || i.len() > 63 => return Err("bad interface name".into()),
            Some((i, _)) if !i.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)) => {
                return Err(format!("bad interface name '{i}'"));
            }
            Some(x) => x,
        };
        let (host, port) = match s.rsplit_once(':') {
            None => (s, DEFAULT_PORT),
            Some((host, port)) => {
                let n = digits(port, 5).and_then(|p| u16::try_from(p).ok()).filter(|p| *p > 0);
                (host, n.ok_or_else(|| format!("bad port '{port}' (1 to 65535)"))?)
            }
        };
        let ip = parse_ipv4(host).ok_or_else(|| format!("'{host}' is not an IPv4 address (a.b.c.d)"))?;
        if ip[0] == 0 {
            return Err(format!("{host} is not an address to stream to"));
        }
        if ip[0] >= 240 {
            return Err(format!("{host} is a reserved or broadcast address"));
        }
        let a = UdpAddress { iface: iface.into(), ip, port };
        if !iface.is_empty() && !a.multicast() {
            return Err("an interface applies to a multicast group only (224.0.0.0 to 239.255.255.255)".into());
        }
        Ok(a)
    }
}

pub(crate) fn trim(s: &str) -> &str {
    s.trim_matches([' ', '\t', '\r', '\n'])
}
/// 1 to `max` digits.
pub(crate) fn digits(s: &str, max: usize) -> Option<u32> {
    (!s.is_empty() && s.len() <= max && s.bytes().all(|c| c.is_ascii_digit())).then(|| s.parse().ok())?
}
/// "a.b.c.d"; a number can start with 0.
pub(crate) fn parse_ipv4(s: &str) -> Option<[u8; 4]> {
    let mut parts = s.split('.').map(|p| digits(p, 3).and_then(|v| u8::try_from(v).ok()));
    let ip = [parts.next()??, parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(ip)
}

/// An IPv4 address of an interface, for the choice of the default address.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Interface {
    pub name: String,
    pub ip: [u8; 4],
    pub up: bool,
    pub running: bool,
    pub loopback: bool,
    pub point_to_point: bool,
}

/// The address of the best interface (up and running, not the loopback, not
/// point-to-point such as a VPN, not link-local 169.254.x.x if there is another), with
/// the default port; else 127.0.0.1:5600.
pub fn pick_address(all: &[Interface]) -> UdpAddress {
    let usable = |i: &&Interface| i.up && !i.loopback && !i.point_to_point && !matches!(i.ip[0], 0 | 127 | 224..);
    let rank = |i: &&Interface| 2 * u8::from(!i.running) + u8::from(i.ip[..2] == [169, 254]);
    let ip = all.iter().filter(usable).min_by_key(rank).map_or([127, 0, 0, 1], |i| i.ip);
    UdpAddress { iface: String::new(), ip, port: DEFAULT_PORT }
}
pub fn default_address() -> UdpAddress {
    pick_address(&interfaces())
}

/// The interfaces of this computer.
#[cfg(unix)]
pub fn interfaces() -> Vec<Interface> {
    let mut out = Vec::new();
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: on success `list` is a linked list, which is read and then freed once.
    unsafe {
        if libc::getifaddrs(&mut list) != 0 {
            return out;
        }
        let mut next = list;
        while let Some(a) = next.as_ref() {
            next = a.ifa_next;
            if a.ifa_addr.is_null() || i32::from((*a.ifa_addr).sa_family) != libc::AF_INET {
                continue;
            }
            let address = a.ifa_addr.cast::<libc::sockaddr_in>().read_unaligned();
            let has = |flag: libc::c_int| a.ifa_flags & flag as libc::c_uint != 0;
            out.push(Interface {
                name: std::ffi::CStr::from_ptr(a.ifa_name).to_string_lossy().into_owned(),
                ip: address.sin_addr.s_addr.to_ne_bytes(),
                up: has(libc::IFF_UP),
                running: has(libc::IFF_RUNNING),
                loopback: has(libc::IFF_LOOPBACK),
                point_to_point: has(libc::IFF_POINTOPOINT),
            });
        }
        libc::freeifaddrs(list);
    }
    out
}
/// The interfaces of this computer.
#[cfg(windows)]
pub fn interfaces() -> Vec<Interface> {
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::*;
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};
    let mut out = Vec::new();
    let mut size = 16u32 << 10;
    let mut buf: Vec<u64> = Vec::new(); // aligned for the structures
    let mut rc = ERROR_BUFFER_OVERFLOW;
    let skip = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    for _ in 0..3 {
        if rc != ERROR_BUFFER_OVERFLOW {
            break;
        }
        buf.resize(size.div_ceil(8) as usize, 0);
        // SAFETY: the buffer has `size` bytes.
        rc =
            unsafe { GetAdaptersAddresses(AF_INET.into(), skip, std::ptr::null(), buf.as_mut_ptr().cast(), &mut size) };
    }
    if rc != NO_ERROR {
        return out;
    }
    let mut adapter = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    // SAFETY: the call filled the buffer with linked lists that end with null.
    while let Some(a) = unsafe { adapter.as_ref() } {
        adapter = a.Next;
        // SAFETY: a wide text that ends with 0.
        let name = unsafe {
            let len = (0..).take_while(|&i| *a.FriendlyName.add(i) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(a.FriendlyName, len))
        };
        let mut unicast = a.FirstUnicastAddress;
        // SAFETY: as above.
        while let Some(u) = unsafe { unicast.as_ref() } {
            unicast = u.Next;
            let address = u.Address.lpSockaddr;
            // SAFETY: the family says which structure it is.
            if address.is_null() || unsafe { (*address).sa_family } != AF_INET {
                continue;
            }
            // SAFETY: as above.
            let ip = unsafe { address.cast::<SOCKADDR_IN>().read_unaligned().sin_addr.S_un.S_addr };
            let up = a.OperStatus == IfOperStatusUp;
            out.push(Interface {
                name: name.clone(),
                ip: ip.to_ne_bytes(),
                up,
                running: up,
                loopback: a.IfType == IF_TYPE_SOFTWARE_LOOPBACK,
                point_to_point: a.IfType == IF_TYPE_PPP || a.IfType == IF_TYPE_TUNNEL,
            });
        }
    }
    out
}

/// Follows the sample index of the data messages, for the subscriber. UDP can lose,
/// repeat and (rarely) reorder messages.
#[derive(Debug, Clone, Default)]
pub struct Tracker {
    /// The stream ID, and the index of the next sample.
    at: Option<(u32, u64)>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The stream starts here.
    First,
    /// The next samples.
    InOrder,
    /// So many samples are missing before this message.
    Lost(u64),
    /// It is before the expected index (late or repeated): drop it.
    Late,
    /// Another stream ID: the source started again.
    NewStream,
}
impl Tracker {
    /// Goes on from a stream ID and the index of the next sample.
    pub fn at(at: Option<(u32, u64)>) -> Self {
        Tracker { at }
    }
    pub fn next(&mut self, h: &Header) -> Event {
        let event = match self.at {
            None => Event::First,
            Some((id, _)) if id != h.stream_id => Event::NewStream,
            Some((_, expected)) if h.index == expected => Event::InOrder,
            Some((_, expected)) if h.index > expected => Event::Lost(h.index - expected),
            // Also a message that overlaps the expected index: a part of it is a
            // repeat, and the next message shows the rest as lost.
            Some(_) => return Event::Late,
        };
        self.at = Some((h.stream_id, h.index.wrapping_add(h.count.into())));
        event
    }
    pub fn reset(&mut self) {
        self.at = None;
    }
    pub fn stream_id(&self) -> Option<u32> {
        self.at.map(|a| a.0)
    }
    /// The index of the next sample.
    pub fn expected(&self) -> Option<u64> {
        self.at.map(|a| a.1)
    }
}
