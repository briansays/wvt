//! What macOS asks of a program with a Dock icon: to open files (Finder's Open With, a drop on the
//! icon), and to quit (Command-Q, the Dock menu, a logout).
//!
//! AppKit asks the application delegate. It must be the one of winit 0.30, which has neither
//! method, so `install` adds them to its class.
use std::ffi::CStr;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};

use bstr::BString;
use egui::Context;
use objc2::ffi::class_addMethod;
use objc2::rc::autoreleasepool;
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{sel, MainThreadMarker};
use objc2_app_kit::NSApplication;
use objc2_foundation::{NSArray, NSURL};

static FILES: Mutex<Vec<BString>> = Mutex::new(Vec::new());
static QUIT: AtomicBool = AtomicBool::new(false);
static WINDOW: OnceLock<Context> = OnceLock::new();

/// `ctx` gets a frame when there is something to take.
pub fn wake(ctx: &Context) {
    let _ = WINDOW.set(ctx.clone());
}
fn changed() {
    if let Some(ctx) = WINDOW.get() {
        ctx.request_repaint();
    }
}
/// The files to open since the last call.
pub fn take_files() -> Vec<BString> {
    std::mem::take(&mut *FILES.lock().unwrap_or_else(PoisonError::into_inner))
}
/// Whether to quit since the last call.
pub fn take_quit() -> bool {
    QUIT.swap(false, Relaxed)
}

/// `application:openURLs:`. A file at the start comes before the window.
extern "C-unwind" fn open_urls(_: &AnyObject, _: Sel, _: &AnyObject, urls: &NSArray<NSURL>) {
    let mut files = FILES.lock().unwrap_or_else(PoisonError::into_inner);
    for url in urls.iter().filter(|u| u.isFileURL()) {
        // SAFETY: the text ends with a zero, and lives as long as `url` (or the pool of this event).
        let path = unsafe { CStr::from_ptr(url.fileSystemRepresentation().as_ptr()) };
        files.push(path.to_bytes().into());
    }
    drop(files);
    changed();
}
/// `applicationShouldTerminate:`. AppKit would end the process at once. Not now
/// (`NSTerminateCancel`): the window closes first, which ends a recording and writes its files.
extern "C-unwind" fn should_terminate(_: &AnyObject, _: Sel, _: &AnyObject) -> usize {
    if WINDOW.get().is_none() {
        return 1; // NSTerminateNow
    }
    QUIT.store(true, Relaxed);
    changed();
    0
}

/// After the event loop is made, and before it runs. `false`: this winit is not the one above.
pub fn install() -> bool {
    let Some(main) = MainThreadMarker::new() else { return false };
    let app = NSApplication::sharedApplication(main);
    let Some(delegate) = app.delegate() else { return false };
    let object: &AnyObject = (*delegate).as_ref();
    let class: *const AnyClass = object.class();
    type Open = extern "C-unwind" fn(&AnyObject, Sel, &AnyObject, &NSArray<NSURL>);
    type Terminate = extern "C-unwind" fn(&AnyObject, Sel, &AnyObject) -> usize;
    // SAFETY: the functions have the arguments that AppKit passes to these methods, and the types
    // say so: v void, @ object, : selector, Q unsigned long. A class takes new methods at any time.
    let added = unsafe {
        let open = std::mem::transmute::<Open, Imp>(open_urls);
        let terminate = std::mem::transmute::<Terminate, Imp>(should_terminate);
        let class = class.cast_mut();
        class_addMethod(class, sel!(application:openURLs:), open, c"v@:@@".as_ptr()).as_bool()
            && class_addMethod(class, sel!(applicationShouldTerminate:), terminate, c"Q@:@".as_ptr()).as_bool()
    };
    // AppKit looks for the methods when it gets the delegate.
    autoreleasepool(|_| {
        app.setDelegate(None);
        app.setDelegate(Some(&delegate));
    });
    added
}
