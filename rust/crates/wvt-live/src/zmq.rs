//! The part of libzmq that wvt uses. A [`Socket`] has its own context.
use std::ffi::{c_char, c_int, c_void, CStr, CString};

mod sys {
    use super::*;
    /// `zmq_msg_t`
    #[repr(C, align(8))]
    pub struct Msg(pub [u8; 64]);
    extern "C" {
        pub fn zmq_errno() -> c_int;
        pub fn zmq_strerror(errnum: c_int) -> *const c_char;
        pub fn zmq_has(capability: *const c_char) -> c_int;
        pub fn zmq_ctx_new() -> *mut c_void;
        pub fn zmq_ctx_term(context: *mut c_void) -> c_int;
        pub fn zmq_socket(context: *mut c_void, kind: c_int) -> *mut c_void;
        pub fn zmq_close(socket: *mut c_void) -> c_int;
        pub fn zmq_setsockopt(socket: *mut c_void, option: c_int, value: *const c_void, len: usize) -> c_int;
        pub fn zmq_getsockopt(socket: *mut c_void, option: c_int, value: *mut c_void, len: *mut usize) -> c_int;
        pub fn zmq_bind(socket: *mut c_void, addr: *const c_char) -> c_int;
        pub fn zmq_connect(socket: *mut c_void, addr: *const c_char) -> c_int;
        pub fn zmq_join(socket: *mut c_void, group: *const c_char) -> c_int;
        pub fn zmq_msg_init(msg: *mut Msg) -> c_int;
        pub fn zmq_msg_init_size(msg: *mut Msg, size: usize) -> c_int;
        pub fn zmq_msg_close(msg: *mut Msg) -> c_int;
        pub fn zmq_msg_send(msg: *mut Msg, socket: *mut c_void, flags: c_int) -> c_int;
        pub fn zmq_msg_recv(msg: *mut Msg, socket: *mut c_void, flags: c_int) -> c_int;
        pub fn zmq_msg_data(msg: *mut Msg) -> *mut c_void;
        pub fn zmq_msg_size(msg: *const Msg) -> usize;
        pub fn zmq_msg_more(msg: *const Msg) -> c_int;
        pub fn zmq_msg_set_group(msg: *mut Msg, group: *const c_char) -> c_int;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Pub = 1,
    Sub = 2,
    Pull = 7,
    Push = 8,
    Radio = 14,
    Dish = 15,
}
impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Pub => "PUB",
            Kind::Sub => "SUB",
            Kind::Pull => "PULL",
            Kind::Push => "PUSH",
            Kind::Radio => "RADIO",
            Kind::Dish => "DISH",
        }
    }
}

/// Socket options with an `int` value.
#[derive(Debug, Clone, Copy)]
pub enum Opt {
    SendBuffer = 11,
    ReceiveBuffer = 12,
    LingerMs = 17,
    SendHwm = 23,
    ReceiveHwm = 24,
    MulticastHops = 25,
    ReceiveTimeoutMs = 27,
    MulticastLoop = 96,
}
const SUBSCRIBE: c_int = 6;
const MAX_MESSAGE_SIZE: c_int = 22;
const LAST_ENDPOINT: c_int = 32;
const DONT_WAIT: c_int = 1;
const SEND_MORE: c_int = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub code: i32,
    pub text: String,
}
impl Error {
    fn last() -> Error {
        // SAFETY: `zmq_strerror` gives a static string for each number.
        let (code, text) = unsafe {
            let code = sys::zmq_errno();
            (code, CStr::from_ptr(sys::zmq_strerror(code)))
        };
        Error { code, text: text.to_string_lossy().into_owned() }
    }
    pub fn in_use(&self) -> bool {
        self.code == libc::EADDRINUSE
    }
    pub fn not_available(&self) -> bool {
        self.code == libc::EADDRNOTAVAIL
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}
fn check(rc: c_int) -> Result<c_int, Error> {
    if rc < 0 {
        Err(Error::last())
    } else {
        Ok(rc)
    }
}

/// True when libzmq has the draft API.
pub fn has_draft() -> bool {
    // SAFETY: a C string.
    unsafe { sys::zmq_has(c"draft".as_ptr()) != 0 }
}

/// Up to the first NUL, as C reads it.
fn c_text(s: &[u8]) -> CString {
    CString::new(s.split(|b| *b == 0).next().unwrap_or_default()).unwrap_or_default()
}

/// A message, closed when it is dropped.
struct Msg(sys::Msg);
impl Msg {
    fn new() -> Msg {
        let mut m = sys::Msg([0; 64]);
        // SAFETY: `m` has the size and the alignment of a zmq_msg_t.
        unsafe { sys::zmq_msg_init(&mut m) };
        Msg(m)
    }
    fn with(data: &[u8]) -> Result<Msg, Error> {
        let mut m = sys::Msg([0; 64]);
        // SAFETY: as in `new`; after a success the message has `data.len()` bytes.
        unsafe {
            check(sys::zmq_msg_init_size(&mut m, data.len()))?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), sys::zmq_msg_data(&mut m).cast(), data.len());
        }
        Ok(Msg(m))
    }
    fn bytes(&mut self) -> &[u8] {
        // SAFETY: the data belongs to the message, which is borrowed. An empty message may
        // have no data.
        unsafe {
            match sys::zmq_msg_size(&self.0) {
                0 => &[],
                n => std::slice::from_raw_parts(sys::zmq_msg_data(&mut self.0).cast(), n),
            }
        }
    }
}
impl Drop for Msg {
    fn drop(&mut self) {
        // SAFETY: initialized in `new` or `with`; a sent message is an empty one.
        unsafe { sys::zmq_msg_close(&mut self.0) };
    }
}

pub struct Socket {
    ctx: *mut c_void,
    sock: *mut c_void,
}
// SAFETY: a socket may move to another thread with a full fence, which every way to move
// a value between threads has. It is not `Sync`: one thread at a time uses it.
unsafe impl Send for Socket {}

impl Socket {
    pub fn new(kind: Kind) -> Result<Socket, Error> {
        // SAFETY: plain calls; `Drop` takes the half-made value after an error.
        unsafe {
            let mut s = Socket { ctx: sys::zmq_ctx_new(), sock: std::ptr::null_mut() };
            if s.ctx.is_null() {
                return Err(Error::last());
            }
            s.sock = sys::zmq_socket(s.ctx, kind as c_int);
            if s.sock.is_null() {
                return Err(Error::last());
            }
            Ok(s)
        }
    }
    fn set_raw(&self, option: c_int, value: &[u8]) {
        // The defaults of libzmq stay when the system does not allow a value.
        // SAFETY: `value` is valid for its length.
        unsafe { sys::zmq_setsockopt(self.sock, option, value.as_ptr().cast(), value.len()) };
    }
    pub fn set(&self, option: Opt, value: i32) {
        self.set_raw(option as c_int, &value.to_ne_bytes());
    }
    /// libzmq drops a larger message, and on TCP the connection.
    pub fn set_max_message(&self, bytes: usize) {
        self.set_raw(MAX_MESSAGE_SIZE, &(bytes as i64).to_ne_bytes());
    }
    pub fn subscribe(&self, topic: &[u8]) {
        self.set_raw(SUBSCRIBE, topic);
    }
    pub fn bind(&self, endpoint: &str) -> Result<(), Error> {
        // SAFETY: a C string that lives during the call.
        check(unsafe { sys::zmq_bind(self.sock, c_text(endpoint.as_bytes()).as_ptr()) }).map(drop)
    }
    pub fn connect(&self, endpoint: &str) -> Result<(), Error> {
        // SAFETY: as in `bind`.
        check(unsafe { sys::zmq_connect(self.sock, c_text(endpoint.as_bytes()).as_ptr()) }).map(drop)
    }
    /// DISH: receives this group.
    pub fn join(&self, group: &[u8]) -> Result<(), Error> {
        // SAFETY: as in `bind`.
        check(unsafe { sys::zmq_join(self.sock, c_text(group).as_ptr()) }).map(drop)
    }
    /// After `bind`: "tcp://127.0.0.1:41234".
    pub fn last_endpoint(&self) -> String {
        let mut buf = [0u8; 256];
        let mut len = buf.len();
        // SAFETY: `buf` is valid for `len` bytes.
        unsafe { sys::zmq_getsockopt(self.sock, LAST_ENDPOINT, buf.as_mut_ptr().cast(), &mut len) };
        CStr::from_bytes_until_nul(&buf).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }

    /// Sends one frame without waiting. False: the socket dropped it (its queue is full,
    /// or it has no peer). `group`: for a RADIO.
    pub fn send(&self, data: &[u8], group: Option<&[u8]>, more: bool) -> Result<bool, Error> {
        let mut m = Msg::with(data)?;
        // SAFETY: an initialized message and an open socket; after a success libzmq owns
        // the data and leaves an empty message.
        let sent = unsafe {
            if let Some(g) = group {
                sys::zmq_msg_set_group(&mut m.0, c_text(g).as_ptr());
            }
            check(sys::zmq_msg_send(&mut m.0, self.sock, DONT_WAIT | if more { SEND_MORE } else { 0 }))
        };
        match sent {
            Ok(_) => Ok(true),
            Err(e) if e.code == libc::EAGAIN || e.code == libc::EINTR => Ok(false),
            Err(e) => Err(e),
        }
    }
    /// Reads one frame, and gives it to `f`. `Some(true)`: the message has more frames.
    /// `None`: nothing in the time of [`Opt::ReceiveTimeoutMs`].
    pub fn receive(&self, f: impl FnOnce(&[u8])) -> Option<bool> {
        let mut m = Msg::new();
        // SAFETY: an initialized message and an open socket.
        check(unsafe { sys::zmq_msg_recv(&mut m.0, self.sock, 0) }).ok()?;
        f(m.bytes());
        // SAFETY: an initialized message.
        Some(unsafe { sys::zmq_msg_more(&m.0) } != 0)
    }
}
impl Drop for Socket {
    fn drop(&mut self) {
        // SAFETY: each is closed once. The context waits for the linger time of the socket.
        unsafe {
            if !self.sock.is_null() {
                sys::zmq_close(self.sock);
            }
            if !self.ctx.is_null() {
                sys::zmq_ctx_term(self.ctx);
            }
        }
    }
}
