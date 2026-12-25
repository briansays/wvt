//! The port of tools/log_check.cpp. The logger is one per process, so its
//! parts run in one test, in order.
use bstr::BString;
use std::ffi::OsString;
use std::io::Write;
use std::sync::{Arc, Mutex};
use wvt_common::log::{self, Config, Level};
use wvt_common::{log_debug, log_error, log_info, log_warn, os};

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);
impl Write for Buffer {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Buffer {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

fn slurp(p: &[u8]) -> String {
    std::fs::read_to_string(os::to_path(p)).unwrap()
}

fn start(dir: &[u8], change: impl FnOnce(&mut Config)) -> (Buffer, BString) {
    let con = Buffer::default();
    let mut cfg = Config { dir: dir.into(), console_stream: Some(Box::new(con.clone())), ..Config::default() };
    change(&mut cfg);
    log::init(cfg);
    (con, log::file_path())
}

struct Parsed {
    ok: bool,
    cfg: Config,
    rest: String,
}
fn parse(line: &str) -> Parsed {
    let mut args: Vec<OsString> = std::iter::once("wvt").chain(line.split_whitespace()).map(Into::into).collect();
    let mut cfg = Config::default();
    let ok = log::parse_args(&mut args, &mut cfg).is_ok();
    let rest = args.iter().skip(1).map(|a| a.to_str().unwrap()).collect::<Vec<_>>().join(" ");
    Parsed { ok, cfg, rest }
}

#[test]
fn arguments() {
    let p = parse("rec.cu8");
    assert!(p.ok && !p.cfg.verbose && p.cfg.console == Level::Warn && p.rest == "rec.cu8");
    let p = parse("-v rec.cu8");
    assert!(p.ok && p.cfg.verbose && p.cfg.console == Level::Info && p.rest == "rec.cu8");
    let p = parse("-v debug rec.cu8");
    assert!(p.ok && p.cfg.console == Level::Debug && p.rest == "rec.cu8");
    let p = parse("--verbose ERROR -r 2.4M");
    assert!(p.ok && p.cfg.console == Level::Error && p.rest == "-r 2.4M");
    let p = parse("--verbose=warning");
    assert!(p.ok && p.cfg.console == Level::Warn && p.cfg.verbose);
    let p = parse("-vDEBUG");
    assert!(p.ok && p.cfg.console == Level::Debug);
    assert!(!parse("--verbose=loud").ok);
    let p = parse("--log-dir /x --no-log-file --view 0:1");
    assert!(p.ok && p.cfg.dir == "/x" && !p.cfg.file && p.rest == "--view 0:1");
    assert!(!parse("--log-dir").ok);
    let p = parse("-v ./debug");
    assert!(p.ok && p.cfg.console == Level::Info && p.rest == "./debug");
    let p = parse("a -- -v --no-log-file");
    assert!(p.ok && p.cfg.file && !p.cfg.verbose && p.rest == "a -- -v --no-log-file");
    assert_eq!(Level::parse("Warning"), Some(Level::Warn));
    assert_eq!(Level::parse("loud"), None);
}

#[test]
fn logger() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = os::from_path(tmp.path());
    log_file(&dir);
    verbose_console(&dir);
    status_and_progress(&dir);
    no_file(&dir);
    missing_folder(&dir);
    threads(&dir);
}

fn log_file(dir: &[u8]) {
    let slash = os::join(dir, "");
    let set = |c: &mut Config| c.command_line = "wvt --test".into();
    let (con, path) = start(&slash, set);
    assert!(path.starts_with(&os::join(dir, "wvt_log_")[..]), "{path}");
    let name = os::base_name(&path);
    assert!(name.len() == "wvt_log_YYYYMMDD_HHMMSS.log".len() && name.ends_with(b".log"));
    log_debug!("test", "debug line {}", 1);
    log_info!("test", "info line");
    assert!(slurp(&path).ends_with("[INFO ] [test] info line\n"), "each line is in the file at once");
    log_warn!("test", "warn line\n");
    log_error!("test", "error line");
    assert_eq!(con.text(), "wvt: warning: warn line\nwvt: error line\n");

    // A second run in the same second must not overwrite the first.
    let (_, path2) = start(&slash, set);
    assert!(!path2.is_empty() && path2 != path);
    let f = slurp(&path);
    for want in [
        "# command: wvt --test\n",
        "# build: git unknown, RTL-SDR off, UHD off, audio off\n",
        "# os: ",
        "[DEBUG] [test] debug line 1\n",
        "[INFO ] [test] info line\n",
        "[WARN ] [test] warn line\n",
        "[ERROR] [test] error line\n",
    ] {
        assert_eq!(f.matches(want).count(), 1, "{want}");
    }
    let long = "x".repeat(2000);
    log_info!("test", "{long}");
    log::flush();
    assert!(slurp(&path2).contains(&long));
}

fn verbose_console(dir: &[u8]) {
    let (con, _) = start(dir, |c| {
        c.verbose = true;
        c.console = Level::Debug;
    });
    log_debug!("live", "tuned");
    let c = con.text();
    let line = c.lines().last().unwrap();
    assert_eq!(line.find("[DEBUG] [live] tuned"), Some(13), "HH:MM:SS.mmm, then the level: {line}");
}

fn status_and_progress(dir: &[u8]) {
    let (con, path) = start(dir, |_| {});
    let progress = |s: &str| log::progress("rec", format_args!("{s}"));
    log::status("rec", format_args!("wrote {}", "x.cf32"));
    progress("1 s  2 MB   ");
    progress("2 s  4 MB   ");
    log_warn!("rec", "gap");
    progress("3 s  6 MB   ");
    log::progress_end();
    log::progress_end(); // no second newline
    progress("again");
    log::progress_end();
    log::status("rec", format_args!("done"));
    assert_eq!(
        con.text(),
        "wvt: wrote x.cf32\n\rwvt: 1 s  2 MB   \rwvt: 2 s  4 MB   \nwvt: warning: gap\n\
         \rwvt: 3 s  6 MB   \n\rwvt: again\nwvt: done\n"
    );
    log::shutdown();
    let f = slurp(&path);
    assert!(f.contains("[INFO ] [rec] wrote x.cf32") && f.contains("[INFO ] [rec] done"));
    assert!(f.contains("[DEBUG] [rec] 1 s  2 MB\n") && f.contains("[DEBUG] [rec] again\n"));
    assert!(!f.contains("2 s  4 MB") && !f.contains("3 s  6 MB"), "throttled");
}

fn no_file(dir: &[u8]) {
    let (_, path) = start(dir, |c| c.file = false);
    assert!(path.is_empty() && !log::enabled(Level::Debug));
    let blocker = os::join(dir, "a_file"); // a folder below a file cannot be made
    std::fs::write(os::to_path(&blocker), "").unwrap();
    let below = os::join(&blocker, "wvt");
    let (con, path) = start(&below, |_| {});
    assert!(path.is_empty());
    assert!(con.text().starts_with(&format!("wvt: warning: cannot create a log file in {below}")), "{}", con.text());
}

fn missing_folder(dir: &[u8]) {
    let (_, path) = start(&os::join(dir, "new/logs/"), |_| {});
    assert!(path.starts_with(&os::join(dir, "new/logs")[..]), "{path}");
    log::shutdown();
    assert!(slurp(&path).starts_with("# wvt log, started"));
}

fn threads(dir: &[u8]) {
    let (_, path) = start(dir, |_| {});
    std::thread::scope(|s| {
        for t in 0..8 {
            s.spawn(move || (0..2000).for_each(|i| log_debug!("thr", "thread {t} line {i} end")));
        }
    });
    log::shutdown();
    let f = slurp(&path);
    let lines: Vec<&str> = f.lines().filter(|l| l.contains("[thr]")).collect();
    assert_eq!(lines.len(), 16000);
    assert!(lines.iter().all(|l| l.contains("[DEBUG] [thr] thread ") && l.ends_with(" end")));
}
