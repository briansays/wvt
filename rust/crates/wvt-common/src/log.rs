//! Leveled logging to the console and a per-run log file. The console shows
//! WARN and up unless `-v` lowers it; the file, when open, gets everything.
//! Safe from any thread, but not from real-time callbacks: a line takes a
//! mutex and may do file I/O. Before [`init`] it prints WARN and up to stderr.
use crate::{os, time};
use bstr::{BString, ByteSlice};
use std::ffi::OsString;
use std::fmt::Arguments;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

const OFF: u8 = 4;

impl Level {
    /// "debug", "info", "warn", "warning", "error", any case.
    pub fn parse(s: &str) -> Option<Level> {
        Some(match s.to_ascii_lowercase().as_str() {
            "debug" => Level::Debug,
            "info" => Level::Info,
            "warn" | "warning" => Level::Warn,
            "error" => Level::Error,
            _ => return None,
        })
    }
    pub fn name(self) -> &'static str {
        ["DEBUG", "INFO", "WARN", "ERROR"][self as usize]
    }
}

pub type Console = Box<dyn Write + Send>;

/// Which optional parts this program has, for the header of the log file.
#[derive(Debug, Clone, Copy, Default)]
pub struct Features {
    pub rtlsdr: bool,
    pub uhd: bool,
    pub audio: bool,
}

pub struct Config {
    pub console: Level,
    /// `-v` was given: console lines with the time instead of "wvt: ...".
    pub verbose: bool,
    pub file: bool,
    /// Empty: $WVT_LOG_DIR, then the temporary folder. Made if it is missing.
    pub dir: BString,
    pub command_line: BString,
    /// The git commit and version tag; empty = "unknown".
    pub build: String,
    pub features: Features,
    /// `None` = stderr.
    pub console_stream: Option<Console>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            console: Level::Warn,
            verbose: false,
            file: true,
            dir: BString::default(),
            command_line: BString::default(),
            build: String::new(),
            features: Features::default(),
            console_stream: None,
        }
    }
}

struct State {
    verbose: bool,
    console: Option<Console>,
    file: Option<BufWriter<File>>,
    path: BString,
    /// A "\r" progress line is on the console without its newline.
    progress_open: bool,
    last_progress_file: Option<Instant>,
}

static CONSOLE_MIN: AtomicU8 = AtomicU8::new(Level::Warn as u8);
static FILE_MIN: AtomicU8 = AtomicU8::new(OFF);
static STATE: Mutex<State> = Mutex::new(State {
    verbose: false,
    console: None,
    file: None,
    path: BString::new(Vec::new()),
    progress_open: false,
    last_progress_file: None,
});

/// Takes every line instead of the console and the file (the C++ program owns
/// the log when it links the Rust modules).
pub type Forward = fn(Level, component: &str, message: &str);
static FORWARD: Mutex<Option<Forward>> = Mutex::new(None);

pub fn set_forward(f: Option<Forward>) {
    *FORWARD.lock().unwrap_or_else(PoisonError::into_inner) = f;
    // All levels pass: the receiver filters.
    FILE_MIN.store(if f.is_some() { Level::Debug as u8 } else { OFF }, Relaxed);
}

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

impl State {
    fn print(&mut self, text: Arguments) {
        // Nobody can be told that stderr is gone.
        let _ = match &mut self.console {
            Some(c) => c.write_fmt(text).and_then(|()| c.flush()),
            None => std::io::stderr().write_fmt(text),
        };
    }
    fn end_progress(&mut self) {
        if std::mem::take(&mut self.progress_open) {
            self.print(format_args!("\n"));
        }
    }
    fn print_file(&mut self, text: Arguments) {
        if let Some(f) = &mut self.file {
            let _ = f.write_fmt(text); // a full disk must not stop wvt
        }
    }
    fn close_file(&mut self) {
        if let Some(mut f) = self.file.take() {
            let _ = f.flush();
        }
        self.path.clear();
        FILE_MIN.store(OFF, Relaxed);
    }
}

/// "YYYY-MM-DD HH:MM:SS.mmm", local time.
fn stamp() -> String {
    let now = time::now();
    let c = time::local(now as i64);
    let ms = (now.fract() * 1000.0) as u32;
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{ms:03}", c.year, c.month, c.day, c.hour, c.minute, c.second)
}

/// Takes `-v`, `--verbose[=LEVEL]`, `-vLEVEL`, `-v LEVEL`, `--log-dir DIR` and
/// `--no-log-file` out of `args` (`args[0]` is the program) and fills `cfg`.
/// "-v LEVEL" takes the next word only if it is a level name.
pub fn parse_args(args: &mut Vec<OsString>, cfg: &mut Config) -> Result<(), String> {
    let mut rest = Vec::with_capacity(args.len());
    let mut it = std::mem::take(args).into_iter().peekable();
    rest.extend(it.next());
    while let Some(arg) = it.next() {
        let text = arg.to_str().unwrap_or("");
        match text {
            "--" => {
                rest.push(arg);
                rest.extend(it.by_ref()); // everything after "--" is not ours
            }
            "-v" | "--verbose" => {
                cfg.verbose = true;
                cfg.console = Level::Info;
                if let Some(l) = it.peek().and_then(|a| a.to_str()).and_then(Level::parse) {
                    cfg.console = l;
                    it.next();
                }
            }
            "--log-dir" => {
                let dir = it.next().ok_or("--log-dir needs a value")?;
                cfg.dir = os::from_path(dir.as_ref());
            }
            "--no-log-file" => cfg.file = false,
            _ => {
                let short = text.strip_prefix("-v").filter(|v| !v.starts_with('-'));
                match text.strip_prefix("--verbose=").or(short) {
                    Some(v) => {
                        cfg.console = Level::parse(v)
                            .ok_or_else(|| format!("unknown log level '{v}' (debug, info, warn, error)"))?;
                        cfg.verbose = true;
                    }
                    None => rest.push(arg),
                }
            }
        }
    }
    *args = rest;
    Ok(())
}

/// Opens a new file; on a name clash (two runs in one second) appends
/// `_<pid>`, then `_<pid>_<n>`.
fn open_unique(dir: &[u8]) -> Result<(File, BString), String> {
    let base = format!("wvt_log_{}", time::local(time::now() as i64).stamp());
    let mut last = String::new();
    for n in 0..100 {
        let pid = std::process::id();
        let name = match n {
            0 => format!("{base}.log"),
            1 => format!("{base}_{pid}.log"),
            _ => format!("{base}_{pid}_{n}.log"),
        };
        let path = os::join(dir, name);
        match OpenOptions::new().write(true).create_new(true).open(os::to_path(&path)) {
            Ok(f) => return Ok((f, path)),
            Err(e) => {
                last = os::error_text(&e);
                if e.kind() != std::io::ErrorKind::AlreadyExists {
                    break;
                }
            }
        }
    }
    Err(last)
}

fn header(cfg: &Config) -> Vec<u8> {
    let on = |b| if b { "on" } else { "off" };
    let build = if cfg.build.is_empty() { "unknown" } else { &cfg.build };
    let f = cfg.features;
    let mut h = format!(
        "# wvt log, started {}, pid {}\n# build: git {build}, RTL-SDR {}, UHD {}, audio {}\n# os: {}\n",
        stamp(),
        std::process::id(),
        on(f.rtlsdr),
        on(f.uhd),
        on(f.audio),
        os::system_description()
    )
    .into_bytes();
    if !cfg.command_line.is_empty() {
        h.extend_from_slice(b"# command: ");
        h.extend_from_slice(&cfg.command_line);
        h.push(b'\n');
    }
    h
}

/// Applies `cfg` and opens `wvt_log_<YYYYMMDD>_<HHMMSS>.log`. It can be called
/// again; the previous file is closed. A file that cannot be opened is one
/// warning, and logging goes on without it. Call [`shutdown`] before the
/// program ends: Rust runs no destructor for the last buffered lines.
pub fn init(cfg: Config) {
    let mut opened = None;
    {
        let mut s = state();
        s.close_file();
        CONSOLE_MIN.store(cfg.console as u8, Relaxed);
        s.verbose = cfg.verbose;
        if cfg.file {
            let from_env =
                || std::env::var_os("WVT_LOG_DIR").filter(|d| !d.is_empty()).map(|d| os::from_path(d.as_ref()));
            let dir = if cfg.dir.is_empty() { from_env().unwrap_or_else(os::temp_dir) } else { cfg.dir.clone() };
            let dir = os::trim_seps(&dir);
            opened = Some(match os::make_dirs(dir).and_then(|()| open_unique(dir)) {
                Ok((f, path)) => {
                    let mut f = BufWriter::new(f);
                    let _ = f.write_all(&header(&cfg)).and_then(|()| f.flush());
                    s.file = Some(f);
                    s.path = path.clone();
                    FILE_MIN.store(Level::Debug as u8, Relaxed);
                    Ok(path)
                }
                Err(e) => Err(format!("cannot create a log file in {}: {e}", dir.as_bstr())),
            });
        }
        s.console = cfg.console_stream;
    }
    match opened {
        Some(Err(warning)) => crate::log_warn!("log", "{warning}"),
        Some(Ok(path)) => crate::log_info!("log", "log file {path}"),
        None => {}
    }
}

pub fn shutdown() {
    state().close_file();
}

/// Empty when there is no file.
pub fn file_path() -> BString {
    state().path.clone()
}

pub fn enabled(l: Level) -> bool {
    l as u8 >= CONSOLE_MIN.load(Relaxed) || l as u8 >= FILE_MIN.load(Relaxed)
}

/// `force`: on the console whatever its level (status messages).
fn emit(l: Level, force: bool, component: &str, args: Arguments) {
    let text = args.to_string(); // outside the lock
    let msg = text.trim_end_matches('\n');
    let forward = *FORWARD.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(f) = forward {
        return f(l, component, msg);
    }
    let ts = stamp();
    let name = l.name();
    let mut s = state();
    if force || l as u8 >= CONSOLE_MIN.load(Relaxed) {
        s.end_progress();
        if s.verbose {
            s.print(format_args!("{} [{name:<5}] [{component}] {msg}\n", &ts[11..]));
        } else if l == Level::Warn {
            s.print(format_args!("wvt: warning: {msg}\n"));
        } else {
            s.print(format_args!("wvt: {msg}\n"));
        }
    }
    s.print_file(format_args!("{ts} [{name:<5}] [{component}] {msg}\n"));
    if l >= Level::Warn {
        if let Some(f) = &mut s.file {
            let _ = f.flush();
        }
    }
}

pub fn write(l: Level, component: &str, args: Arguments) {
    emit(l, false, component, args);
}

/// A message the user always sees, whatever the console level; INFO in the file.
pub fn status(component: &str, args: Arguments) {
    emit(Level::Info, true, component, args);
}

/// A one-line live display, rewritten in place with "\r". Written to the file
/// at DEBUG at most every 10 s. [`progress_end`] ends it.
pub fn progress(component: &str, args: Arguments) {
    let msg = args.to_string();
    let now = Instant::now();
    let mut s = state();
    s.print(format_args!("\rwvt: {msg}"));
    s.progress_open = true;
    if s.last_progress_file.is_none_or(|t| now - t >= Duration::from_secs(10)) {
        s.last_progress_file = Some(now);
        // Trailing padding only matters on the console.
        s.print_file(format_args!("{} [DEBUG] [{component}] {}\n", stamp(), msg.trim_end_matches(' ')));
    }
}

pub fn progress_end() {
    let mut s = state();
    s.end_progress();
    s.last_progress_file = None;
}

pub fn flush() {
    if let Some(f) = &mut state().file {
        let _ = f.flush();
    }
}

/// `log_at!(level, "component", "format", args...)`. Nothing is formatted when no sink takes the level.
#[macro_export]
macro_rules! log_at {
    ($l:expr, $c:expr, $($a:tt)+) => {
        if $crate::log::enabled($l) {
            $crate::log::write($l, $c, format_args!($($a)+));
        }
    };
}
#[macro_export]
macro_rules! log_debug { ($c:expr, $($a:tt)+) => { $crate::log_at!($crate::log::Level::Debug, $c, $($a)+) }; }
#[macro_export]
macro_rules! log_info { ($c:expr, $($a:tt)+) => { $crate::log_at!($crate::log::Level::Info, $c, $($a)+) }; }
#[macro_export]
macro_rules! log_warn { ($c:expr, $($a:tt)+) => { $crate::log_at!($crate::log::Level::Warn, $c, $($a)+) }; }
#[macro_export]
macro_rules! log_error { ($c:expr, $($a:tt)+) => { $crate::log_at!($crate::log::Level::Error, $c, $($a)+) }; }
