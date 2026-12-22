//! Ctrl+C sets a flag, so that a run can close its files.
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

pub fn interrupted() -> bool {
    INTERRUPTED.load(Relaxed)
}

/// `terminate`: also the request to end that `kill` and a service manager send.
#[cfg(unix)]
pub fn catch(terminate: bool) {
    extern "C" fn on_signal(_: libc::c_int) {
        INTERRUPTED.store(true, Relaxed);
    }
    let handler = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
    // SAFETY: the handler only stores to an atomic, which a signal handler may do.
    unsafe {
        libc::signal(libc::SIGINT, handler);
        if terminate {
            libc::signal(libc::SIGTERM, handler);
        }
    }
}

#[cfg(windows)]
pub fn catch(terminate: bool) {
    use windows_sys::core::BOOL;
    use windows_sys::Win32::System::Console::{SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_C_EVENT};
    static TERMINATE: AtomicBool = AtomicBool::new(false);
    unsafe extern "system" fn on_event(event: u32) -> BOOL {
        let ours = matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT) || TERMINATE.load(Relaxed);
        if ours {
            INTERRUPTED.store(true, Relaxed);
        }
        ours.into()
    }
    TERMINATE.fetch_or(terminate, Relaxed);
    // SAFETY: the handler stays valid, and it only uses atomics.
    unsafe { SetConsoleCtrlHandler(Some(on_event), 1) };
}
