//! Waits for several sockets at once.
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

#[derive(Default, Clone, Copy)]
pub struct Ready {
    /// Bytes to read, or the other side closed it.
    pub read: bool,
    pub write: bool,
    pub error: bool,
}
pub struct AllReady {
    pub accept: bool,
    /// In the order of the streams.
    pub streams: Vec<Ready>,
}

#[cfg(unix)]
mod sys {
    pub use libc::{pollfd as PollFd, POLLERR, POLLHUP, POLLIN, POLLNVAL, POLLOUT};
    use std::os::fd::{AsRawFd, RawFd};
    pub fn fd(s: &impl AsRawFd) -> RawFd {
        s.as_raw_fd()
    }
    pub fn poll(fds: &mut [PollFd], ms: i32) -> i32 {
        // SAFETY: a slice of `fds.len()` entries.
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) }
    }
}
#[cfg(windows)]
mod sys {
    use std::os::windows::io::AsRawSocket;
    pub use windows_sys::Win32::Networking::WinSock::{
        WSAPoll, POLLERR, POLLHUP, POLLIN, POLLNVAL, POLLOUT, SOCKET, WSAPOLLFD as PollFd,
    };
    pub fn fd(s: &impl AsRawSocket) -> SOCKET {
        s.as_raw_socket() as SOCKET
    }
    pub fn poll(fds: &mut [PollFd], ms: i32) -> i32 {
        // SAFETY: a slice of `fds.len()` entries.
        unsafe { WSAPoll(fds.as_mut_ptr(), fds.len() as u32, ms) }
    }
}

/// Waits until a client connects, a stream has bytes or closes, or a stream whose flag
/// is set can take more. `None`: nothing in `timeout`.
pub fn wait(listener: &TcpListener, streams: &[(Arc<TcpStream>, bool)], timeout: Duration) -> Option<AllReady> {
    let entry = |fd, events| sys::PollFd { fd, events, revents: 0 };
    let mut fds = vec![entry(sys::fd(listener), sys::POLLIN)];
    fds.extend(streams.iter().map(|(s, out)| entry(sys::fd(&**s), sys::POLLIN | if *out { sys::POLLOUT } else { 0 })));
    let ms = timeout.as_micros().div_ceil(1000).min(i32::MAX as u128) as i32;
    if sys::poll(&mut fds, ms) <= 0 {
        return None;
    }
    let ready = |f: &sys::PollFd| Ready {
        read: f.revents & (sys::POLLIN | sys::POLLHUP) != 0,
        write: f.revents & sys::POLLOUT != 0,
        error: f.revents & (sys::POLLERR | sys::POLLNVAL) != 0,
    };
    Some(AllReady { accept: ready(&fds[0]).read, streams: fds[1..].iter().map(ready).collect() })
}
