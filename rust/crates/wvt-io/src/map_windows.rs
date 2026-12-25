//! The mappings on Windows, with a guard for a drive that goes away (issue #177).
//!
//! Windows does not let a program shorten a mapped file. But a read of a mapped page fails when a
//! network drive or a USB drive is gone: the thread gets EXCEPTION_IN_PAGE_ERROR, which would stop
//! wvt. A vectored exception handler then puts zero pages in the place of the rest of the file, and
//! the read goes on.
use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::ptr::null;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, Once};
use windows_sys::Win32::Foundation::{CloseHandle, EXCEPTION_ACCESS_VIOLATION, EXCEPTION_IN_PAGE_ERROR};
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, EXCEPTION_CONTINUE_EXECUTION, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, MapViewOfFileEx, UnmapViewOfFile, VirtualAlloc, VirtualFree, VirtualQuery,
    FILE_MAP_READ, MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE,
    PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY,
};

/// Views start at multiples of this (dwAllocationGranularity, the same on every Windows).
const GRANULARITY: usize = 64 * 1024;

/// An open view. The handles and pointers are numbers, so that threads can share the table.
struct Entry {
    base: usize,
    len: usize,
    /// The file is in [base, base + mapped); after that there are zero pages.
    mapped: usize,
    mapping: usize,
    /// Null until there is a guard, and after it.
    truncated: *const AtomicBool,
}
// SAFETY: the handler reads `truncated` only under the lock, and `Slot` takes it out under the
// lock before the flag goes away.
unsafe impl Send for Entry {}

static TABLE: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

/// Nothing that holds the lock may read a view or panic, because the handler takes the lock too.
fn table() -> MutexGuard<'static, Vec<Entry>> {
    TABLE.lock().unwrap_or_else(|e| e.into_inner())
}

/// A read-only view of a whole file.
pub struct View {
    base: usize,
    len: usize,
}

impl View {
    /// `None` for an empty file, which cannot be mapped.
    pub fn map(file: &File) -> io::Result<Option<View>> {
        let len = usize::try_from(file.metadata()?.len()).map_err(|_| io::ErrorKind::OutOfMemory)?;
        if len == 0 {
            return Ok(None);
        }
        // SAFETY: the handle of `file` is open, and the results are checked.
        let (mapping, base) = unsafe {
            let mapping = CreateFileMappingW(file.as_raw_handle(), null(), PAGE_READONLY, 0, 0, null());
            if mapping.is_null() {
                return Err(io::Error::last_os_error());
            }
            let base = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, len).Value as usize;
            if base == 0 {
                let e = io::Error::last_os_error();
                CloseHandle(mapping);
                return Err(e);
            }
            (mapping as usize, base)
        };
        table().push(Entry { base, len, mapped: len, mapping, truncated: null() });
        Ok(Some(View { base, len }))
    }
}

impl std::ops::Deref for View {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        // SAFETY: [base, base + len) can be read until `drop`: as the file, or as the zero pages of
        // the handler. For changes of the bytes, see `IqFile::open_with`.
        unsafe { std::slice::from_raw_parts(self.base as *const u8, self.len) }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        let mut table = table();
        let Some(k) = table.iter().position(|e| e.base == self.base) else { return };
        let e = table.swap_remove(k);
        // SAFETY: this view owns these pages, and nothing reads them any more. The lock is held,
        // so the handler does not change them.
        unsafe {
            if e.mapped > 0 {
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: e.base as *mut c_void });
            }
            // Each time that the handler ran, it made one region of zero pages.
            let mut at = e.base + e.mapped.next_multiple_of(GRANULARITY);
            while e.mapped < e.len && at < e.base + e.len {
                let Some(info) = query(at) else { break };
                VirtualFree(info.AllocationBase, 0, MEM_RELEASE);
                at += info.RegionSize;
            }
            CloseHandle(e.mapping as *mut c_void);
        }
    }
}

/// While it exists, a read of the view that fails gives zeros, and sets the flag.
pub struct Slot(usize);

impl Slot {
    /// The view and the flag must outlive the slot (see the fields of `IqFile`).
    pub fn take(view: &View, truncated: &AtomicBool) -> Option<Slot> {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            // SAFETY: `handler` has the signature of a vectored handler, and is never removed.
            unsafe { AddVectoredExceptionHandler(1, Some(handler)) };
        });
        table().iter_mut().find(|e| e.base == view.base)?.truncated = truncated;
        Some(Slot(view.base))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(e) = table().iter_mut().find(|e| e.base == self.0) {
            e.truncated = null();
        }
    }
}

fn query(at: usize) -> Option<MEMORY_BASIC_INFORMATION> {
    // SAFETY: the structure is plain data, for which zeros are valid, and the call only fills it.
    unsafe {
        let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
        let size = size_of::<MEMORY_BASIC_INFORMATION>();
        (VirtualQuery(at as *const c_void, &mut info, size) != 0).then_some(info)
    }
}

/// Runs in the thread whose read failed, as normal code: it can take a lock. It does not allocate.
unsafe extern "system" fn handler(info: *mut EXCEPTION_POINTERS) -> i32 {
    // SAFETY: the system gives a valid record.
    let r = unsafe { &*(*info).ExceptionRecord };
    let lost = r.ExceptionCode == EXCEPTION_IN_PAGE_ERROR;
    // [0]: 0 = read, 1 = write, 8 = execute. wvt only reads the views.
    if !(lost || r.ExceptionCode == EXCEPTION_ACCESS_VIOLATION)
        || r.NumberParameters < 2
        || r.ExceptionInformation[0] != 0
    {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let at = r.ExceptionInformation[1];
    let mut table = table();
    let Some(e) = table.iter_mut().find(|e| !e.truncated.is_null() && at >= e.base && at < e.base + e.len) else {
        return EXCEPTION_CONTINUE_SEARCH;
    };
    if !lost || at >= e.base + e.mapped {
        // Another thread was here while this one read: its pages are in place now.
        let readable = query(at).is_some_and(|i| {
            i.State == MEM_COMMIT && matches!(i.Protect, PAGE_READONLY | PAGE_READWRITE | PAGE_WRITECOPY)
        });
        return if readable { EXCEPTION_CONTINUE_EXECUTION } else { EXCEPTION_CONTINUE_SEARCH };
    }
    // The part before the failure stays the file: some of it can still be in memory.
    let mut keep = (at - e.base) & !(GRANULARITY - 1);
    // SAFETY: these pages belong to the view of this entry, which exists while its slot does.
    // They are replaced at the same addresses, and a thread that reads them meanwhile comes here
    // and waits for the lock.
    unsafe {
        if UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: e.base as *mut c_void }) == 0 {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let base = e.base as *const c_void;
        if keep > 0 && MapViewOfFileEx(e.mapping as *mut c_void, FILE_MAP_READ, 0, 0, keep, base).Value.is_null() {
            keep = 0; // zeros for the whole file
        }
        let from = (e.base + keep) as *const c_void;
        if VirtualAlloc(from, e.mapped - keep, MEM_RESERVE | MEM_COMMIT, PAGE_READONLY).is_null() {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        e.mapped = keep;
        (*e.truncated).store(true, Relaxed);
    }
    EXCEPTION_CONTINUE_EXECUTION
}
