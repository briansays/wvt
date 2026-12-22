//! A read-only memory-mapped IQ recording.
//!
//! If another program makes the file shorter while it is open, a read past
//! the new end would raise SIGBUS and stop wvt. A SIGBUS handler for these
//! mappings puts zero pages there instead, so the read gets zeros, and
//! [`IqFile::truncated`] becomes true (issue #41). wvt does not support viewing
//! a file while it is still being written.
use crate::bluefile::{Header, HEADER_BYTES};
use crate::format::{decode, Cf32, FormatParams};
use bstr::{BStr, BString};
use memmap2::Mmap;
use std::fs::File;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use wvt_common::log_debug;
use wvt_common::os::{error_text, to_path};

/// Immutable after `open`, so it can be shared between threads.
pub struct IqFile {
    path: BString,
    /// Before `map` and `truncated`: the guard must let go of both first.
    _guard: Option<guard::Slot>,
    map: Option<Mmap>,
    data_end: u64,
    truncated: Flag,
}

enum Flag {
    Own(Box<AtomicBool>),
    Shared(&'static AtomicBool),
}

impl Flag {
    fn get(&self) -> &AtomicBool {
        match self {
            Flag::Own(b) => b,
            Flag::Shared(b) => b,
        }
    }
}

impl std::fmt::Debug for IqFile {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "IqFile({:?})", self.path())
    }
}

impl IqFile {
    pub fn open(path: &[u8]) -> Result<IqFile, String> {
        Self::open_with(path, Flag::Own(Box::default()))
    }

    /// `open`, with the place of the flag that [`IqFile::truncated`] reads (the
    /// C++ class has its own).
    pub fn open_with_flag(path: &[u8], truncated: &'static AtomicBool) -> Result<IqFile, String> {
        Self::open_with(path, Flag::Shared(truncated))
    }

    fn open_with(path: &[u8], truncated: Flag) -> Result<IqFile, String> {
        let name = BStr::new(path);
        let file = File::open(to_path(path)).map_err(|e| format!("cannot open '{name}': {}", error_text(&e)))?;
        if !file.metadata().is_ok_and(|m| m.is_file()) {
            return Err(format!("'{name}' is not a regular file"));
        }
        // SAFETY: the mapping is read-only. Another program can change the
        // file under it, as in any program that maps files: the bytes are only
        // ever read as numbers, so a change gives other samples, and `guard`
        // handles a file that gets shorter.
        let map = unsafe { Mmap::map(&file) };
        let map = map.map_err(|e| format!("mmap failed for '{name}': {}", error_text(&e)))?;
        let map = (!map.is_empty()).then_some(map);
        #[cfg(unix)]
        if let Some(m) = &map {
            let _ = m.advise(memmap2::Advice::Random); // only a hint
        }
        let guard = map.as_ref().and_then(|m| guard::Slot::take(m, truncated.get()));
        let mut f = IqFile { path: path.into(), _guard: guard, map, data_end: 0, truncated };
        f.data_end = f.find_data_end();
        log_debug!("file", "opened {name} ({} bytes)", f.size_bytes());
        Ok(f)
    }

    fn find_data_end(&self) -> u64 {
        let size = self.size_bytes();
        if size < HEADER_BYTES as u64 {
            return size;
        }
        match Header::parse(&self.data()[..HEADER_BYTES]) {
            Ok(h) if h.detached == 0 && (h.kind / 1000 == 1 || h.framed()) => {
                let end = h.data_end(size);
                if end < size {
                    log_debug!("file", "{}: BLUE samples end at byte {end} of {size}", self.path);
                }
                end
            }
            _ => size,
        }
    }

    pub fn path(&self) -> &BStr {
        self.path.as_ref()
    }
    pub fn size_bytes(&self) -> u64 {
        self.data().len() as u64
    }
    /// The raw mapped bytes.
    pub fn data(&self) -> &[u8] {
        self.map.as_deref().unwrap_or_default()
    }
    /// The file got shorter after `open`: the samples past its new end read as zeros.
    pub fn truncated(&self) -> bool {
        self.truncated.get().load(Relaxed)
    }
    /// The byte where the samples end: the file size, or the end of the data of a BLUE file.
    pub fn data_end(&self) -> u64 {
        self.data_end
    }

    pub fn num_samples(&self, fp: &FormatParams) -> i64 {
        // A negative header would put sample 0 before the mapping (issue #39).
        if fp.header_bytes < 0 {
            return 0;
        }
        let bytes = self.size_bytes().min(self.data_end) as i64 - fp.header_bytes;
        bytes.max(0) / fp.fmt.bytes() as i64
    }

    /// Reads the samples from `start` on. Samples outside the file are zeros.
    pub fn read(&self, fp: &FormatParams, start: i64, out: &mut [Cf32]) {
        let end = start.saturating_add(out.len() as i64);
        let (lo, hi) = (start.max(0), end.min(self.num_samples(fp)));
        if hi <= lo {
            return out.fill([0.0; 2]);
        }
        let (a, b) = ((lo - start) as usize, (hi - start) as usize);
        out[..a].fill([0.0; 2]);
        out[b..].fill([0.0; 2]);
        let bytes = fp.fmt.bytes();
        let first = fp.header_bytes as usize + lo as usize * bytes;
        decode(fp, &self.data()[first..first + (b - a) * bytes], &mut out[a..b]);
    }
}

#[cfg(unix)]
mod guard {
    use memmap2::Mmap;
    use std::ffi::{c_int, c_void};
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering::*};
    use std::sync::Once;

    /// The open mappings, in a table that the signal handler reads without a lock.
    struct Entry {
        /// The owner's claim on this entry; null = free.
        flag: AtomicPtr<AtomicBool>,
        base: AtomicUsize,
        len: AtomicUsize,
    }
    static TABLE: [Entry; 256] =
        [const { Entry { flag: AtomicPtr::new(null_mut()), base: AtomicUsize::new(0), len: AtomicUsize::new(0) } };
            256];
    /// The action before ours. Never freed: the handler can run at any time.
    static PREVIOUS: AtomicPtr<libc::sigaction> = AtomicPtr::new(null_mut());

    /// The page size, read before the handler is installed.
    static PAGE: AtomicUsize = AtomicUsize::new(4096);

    /// An entry of the table. Dropping it frees the entry.
    pub struct Slot(usize);

    impl Slot {
        /// The mapping and the flag must outlive the slot (see the fields of `IqFile`).
        pub fn take(map: &Mmap, truncated: &AtomicBool) -> Option<Slot> {
            install();
            let flag = std::ptr::from_ref(truncated).cast_mut();
            for (k, e) in TABLE.iter().enumerate() {
                if e.flag.compare_exchange(null_mut(), flag, AcqRel, Relaxed).is_ok() {
                    e.len.store(map.len(), Relaxed);
                    e.base.store(map.as_ptr() as usize, Release);
                    return Some(Slot(k));
                }
            }
            let n = TABLE.len();
            wvt_common::log_warn!("file", "more than {n} files open: a file that gets shorter can stop wvt");
            None
        }
    }

    impl Drop for Slot {
        fn drop(&mut self) {
            let e = &TABLE[self.0];
            e.base.store(0, Release);
            e.len.store(0, Relaxed);
            e.flag.store(null_mut(), Release);
        }
    }

    fn install() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            // SAFETY: `sigaction` is plain data for which zeros are valid. The
            // old action is published before the handler that reads it can
            // run, and `handler` has the signature that SA_SIGINFO asks for.
            unsafe {
                if let Ok(page @ 1..) = usize::try_from(libc::sysconf(libc::_SC_PAGESIZE)) {
                    PAGE.store(page, Relaxed);
                }
                let mut old: libc::sigaction = std::mem::zeroed();
                libc::sigaction(libc::SIGBUS, std::ptr::null(), &mut old);
                PREVIOUS.store(Box::into_raw(Box::new(old)), Release);
                let mut sa: libc::sigaction = std::mem::zeroed();
                let f: extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void) = handler;
                sa.sa_sigaction = f as usize;
                sa.sa_flags = libc::SA_SIGINFO;
                libc::sigemptyset(&mut sa.sa_mask);
                libc::sigaction(libc::SIGBUS, &sa, null_mut());
            }
        });
    }

    /// Only async-signal-safe calls and atomics here: no lock, no allocation.
    extern "C" fn handler(sig: c_int, info: *mut libc::siginfo_t, ctx: *mut c_void) {
        // SAFETY: the system passes a valid siginfo_t to an SA_SIGINFO handler.
        let a = unsafe { (*info).si_addr() } as usize;
        for e in &TABLE {
            let base = e.base.load(Acquire);
            let end = base + e.len.load(Relaxed);
            if base == 0 || a < base || a >= end {
                continue;
            }
            // SAFETY: the faulting read is inside this mapping, so its owner
            // still holds the slot, and with it the mapping and the flag. The
            // pages from the fault to the end of the mapping, which nothing
            // else owns, become zero pages; the read then goes on.
            unsafe {
                let page = PAGE.load(Relaxed);
                let from = a & !(page - 1);
                let len = (end - from).next_multiple_of(page);
                let flags = libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_FIXED;
                if libc::mmap(from as *mut c_void, len, libc::PROT_READ, flags, -1, 0) == libc::MAP_FAILED {
                    break;
                }
                if let Some(flag) = e.flag.load(Acquire).as_ref() {
                    flag.store(true, Relaxed);
                }
            }
            return;
        }
        // Not one of ours: do what would have happened without this handler.
        // SAFETY: PREVIOUS was set before this handler was installed and is
        // never freed. Its function has the signature that its flags name.
        unsafe {
            let old = &*PREVIOUS.load(Acquire);
            match old.sa_sigaction {
                libc::SIG_IGN => {}
                libc::SIG_DFL => {
                    // Returning runs the access again, which now stops the program.
                    libc::signal(sig, libc::SIG_DFL);
                }
                f if old.sa_flags & libc::SA_SIGINFO != 0 => {
                    let f: extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void) = std::mem::transmute(f);
                    f(sig, info, ctx);
                }
                f => {
                    let f: extern "C" fn(c_int) = std::mem::transmute(f);
                    f(sig);
                }
            }
        }
    }
}

/// Windows does not let a program shorten a mapped file. The other failure
/// there, a drive that goes away, is not handled yet (see PORTING.md).
#[cfg(windows)]
mod guard {
    pub struct Slot;
    impl Slot {
        pub fn take(_: &memmap2::Mmap, _: &std::sync::atomic::AtomicBool) -> Option<Slot> {
            None
        }
    }
}
