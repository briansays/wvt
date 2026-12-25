//! wvt-rs against the C++ wvt: the same options and files give the same texts, exit codes
//! and files, and each program receives the stream of the other.
//!
//! `WVT` names the C++ program; CTest sets it (rust/cmake/WvtRust.cmake). Without it, the tests
//! compare with what it answered when it was there: the files in tests/recorded/. To record them
//! again, set `WVT_RECORD=1` too, with a C++ program that has no Rust in it and all the simulated
//! radios, and give the features `window,rtlsdr-sim,bb60-sim,uhd-sim,skiq-sim`.
use std::collections::VecDeque;
use std::fs;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

const RUST: &str = env!("CARGO_BIN_EXE_wvt-rs");

fn cpp() -> Option<PathBuf> {
    std::env::var_os("WVT").map(PathBuf::from)
}

/// The answers of the C++ program in one test, in their order.
struct Recorded {
    file: PathBuf,
    old: Mutex<VecDeque<(String, String)>>,
    new: Mutex<String>,
}
impl Recorded {
    fn new(test: &str) -> Recorded {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/recorded/{test}.txt"));
        let text = if cpp().is_some() { String::new() } else { fs::read_to_string(&file).unwrap() };
        let parts = text.split("\n=====> ").skip(1);
        let old = parts.map(|p| p.split_once('\n').map(|(what, a)| (what.into(), a.into())).unwrap()).collect();
        Recorded { file, old: Mutex::new(old), new: Mutex::default() }
    }
    #[track_caller]
    fn next(&self, what: &str) -> String {
        let (was, answer) = self.old.lock().unwrap().pop_front().unwrap_or_default();
        assert_eq!(was, what, "the next answer in {}", self.file.display());
        answer
    }
    fn add(&self, what: &str, answer: &str) {
        assert!(!answer.contains("\n=====> ") && !what.contains('\n'));
        *self.new.lock().unwrap() += &format!("\n=====> {what}\n{answer}");
    }
}
impl Drop for Recorded {
    fn drop(&mut self) {
        if !std::thread::panicking() && cpp().is_some() && std::env::var_os("WVT_RECORD").is_some() {
            fs::create_dir_all(self.file.parent().unwrap()).unwrap();
            fs::write(&self.file, self.new.get_mut().unwrap()).unwrap();
        }
    }
}

fn command(program: &Path, dir: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(program);
    // A simulated radio keeps its settings.
    let ours = |n: &str| n.starts_with("WVT") && !n.starts_with("WVT_RTLSDR_SIM");
    for (name, _) in std::env::vars_os().filter(|(n, _)| ours(&n.to_string_lossy())) {
        c.env_remove(name);
    }
    // No configuration of the user, and the same folder for both programs.
    c.env("HOME", dir).env("APPDATA", dir).current_dir(dir).stdin(Stdio::null());
    c.args(["--no-log-file", "--config-dir", "."]).args(args);
    c
}

/// Runs of digits as '#', for texts with a date or a duration in them.
fn mask(text: &str, unit: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(|c: char| c.is_ascii_digit()) {
        let end = rest[at..].find(|c: char| !c.is_ascii_digit() && c != '.').map_or(rest.len(), |n| at + n);
        let masked = rest[end..].starts_with(unit) && !unit.is_empty() || end - at >= 6 && rest[end..].starts_with('_');
        let masked = masked || end - at == 6 && rest[..at].ends_with('_');
        out += &rest[..at];
        out += if masked { "#" } else { &rest[at..end] };
        rest = &rest[end..];
    }
    out + rest
}

/// Runs to the end. A command line that opens the window of the C++ program is a mistake in
/// the test: it stops after a while.
#[track_caller]
fn run(program: &Path, dir: &Path, args: &[&str]) -> Output {
    let (mut out, mut err) = (tempfile::tempfile().unwrap(), tempfile::tempfile().unwrap());
    let mut c = command(program, dir, args);
    c.stdout(out.try_clone().unwrap()).stderr(err.try_clone().unwrap());
    let mut child = Running(Some(c.spawn().unwrap()));
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.0.as_mut().unwrap().try_wait().unwrap() {
            break status;
        }
        assert!(start.elapsed() < Duration::from_secs(60), "{} {args:?} does not end", program.display());
        std::thread::sleep(Duration::from_millis(2));
    };
    let text = |f: &mut fs::File| {
        let mut data = Vec::new();
        f.rewind().and_then(|()| f.read_to_end(&mut data)).unwrap();
        data
    };
    Output { status, stdout: text(&mut out), stderr: text(&mut err) }
}

/// Of the C++ program, if it is there, and of the Rust one.
struct Both<T> {
    cpp: Option<T>,
    rust: T,
}
impl<T> Both<T> {
    fn map<U>(self, f: impl Fn(T) -> U) -> Both<U> {
        Both { cpp: self.cpp.map(&f), rust: f(self.rust) }
    }
}

/// Both programs in folders of their own, which `prepare` fills.
struct Pair {
    dirs: [tempfile::TempDir; 2],
    cpp: Option<PathBuf>,
    recorded: Recorded,
}
type Files = Vec<(String, Vec<u8>)>;
impl Pair {
    /// `None` on Windows without the C++ program: the recorded messages are those of Unix.
    fn new(test: &str) -> Option<Pair> {
        let cpp = cpp();
        if cfg!(windows) && cpp.is_none() {
            eprintln!("skipped: the recorded messages are not those of Windows");
            return None;
        }
        let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        Some(Pair { dirs, cpp, recorded: Recorded::new(test) })
    }
    fn write(&self, name: &str, data: impl AsRef<[u8]>) {
        self.dirs.iter().for_each(|d| fs::write(d.path().join(name), &data).unwrap());
    }
    /// The same of each program.
    fn both<T>(&self, f: impl Fn(&Path, &Path) -> T) -> Both<T> {
        let [c, r] = &self.dirs;
        Both { cpp: self.cpp.as_ref().map(|p| f(p, c.path())), rust: f(Path::new(RUST), r.path()) }
    }
    fn run(&self, args: &[&str]) -> Both<Output> {
        self.both(|program, dir| run(program, dir, args))
    }
    /// What C++ said, now or when it was recorded.
    #[track_caller]
    fn of_cpp(&self, what: &str, now: Option<String>) -> String {
        match now {
            Some(text) => {
                self.recorded.add(what, &text);
                text
            }
            None => self.recorded.next(what),
        }
    }
    #[track_caller]
    fn agree(&self, what: &str, text: Both<String>) {
        assert_eq!(self.of_cpp(what, text.cpp), text.rust, "{what} (C++, Rust)");
    }
    /// The same exit code and messages; gives the outputs.
    #[track_caller]
    fn same_run(&self, args: &[&str]) -> Both<Output> {
        let out = self.run(args);
        let text = |o: &Output| {
            format!("exit code {:?}\n{}", o.status.code(), mask(&String::from_utf8_lossy(&o.stderr), " ms"))
        };
        self.agree(&args.join(" "), Both { cpp: out.cpp.as_ref().map(text), rust: text(&out.rust) });
        out
    }
    #[track_caller]
    fn same(&self, args: &[&str]) -> i32 {
        let out = self.same_run(args);
        let code = out.rust.status.code().unwrap();
        self.agree("the text", out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()));
        code
    }
    /// The files that start with `prefix`, by name without the date.
    fn files(&self, prefix: &str) -> Both<Files> {
        self.both(|_, dir| {
            let names = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap());
            let mut all: Vec<_> = names
                .filter(|n| n.starts_with(prefix))
                .map(|n| (mask(&n, ""), fs::read(dir.join(&n)).unwrap()))
                .collect();
            all.sort();
            all
        })
    }
    /// The same files; those with a time in them (metadata, BLUE) without their digits runs.
    #[track_caller]
    fn same_files(&self, prefix: &str) {
        let files = self.files(prefix);
        assert!(!files.rust.is_empty(), "no file {prefix}*");
        for ((name, c), (_, r)) in files.cpp.iter().flatten().zip(&files.rust) {
            if !name.ends_with(".sigmf-meta") {
                assert!(c == r, "{name} differs ({} and {} bytes)", c.len(), r.len());
            }
        }
        self.near_files(prefix, files);
    }
    /// Files of the same size, with the same metadata and the same level all the way.
    #[track_caller]
    fn near_files(&self, prefix: &str, files: Both<Files>) {
        let show = |(name, data): (String, Vec<u8>)| match name.ends_with(".sigmf-meta") {
            true => format!("{name}\n{}", same_starts_sorted(&without_times(&data))),
            false => format!("{name}\n{}", levels(&name, &data)),
        };
        let text = files.map(|f| f.into_iter().map(show).collect::<String>());
        let what = format!("files {prefix}");
        near_text(&self.of_cpp(&what, text.cpp), &text.rust, &what);
    }
}
/// The annotations that start at the same sample in the order of their text: that of C++ depends on
/// the `std::sort` of the system.
fn same_starts_sorted(meta: &str) -> String {
    let start =
        |l: &str| l.trim_start().strip_prefix("{\"core:sample_start\": ")?.split(',').next()?.parse::<u64>().ok();
    let mut lines: Vec<&str> = meta.lines().collect();
    for same in lines.chunk_by_mut(|a, b| start(a).is_some() && start(a) == start(b)) {
        same.sort_by_key(|l| l.trim_end_matches(','));
    }
    lines.iter().map(|l| format!("{}\n", if start(l).is_some() { l.trim_end_matches(',') } else { l })).collect()
}
/// The number of bytes, and the level of the samples in 40 parts of the file.
fn levels(name: &str, data: &[u8]) -> String {
    let start = [(".tmp", 512), (".wav", 44)].iter().find(|(end, _)| name.ends_with(end)).map_or(0, |e| e.1);
    let values: Vec<f64> = match name.rsplit('.').next() {
        Some("cs8" | "cu8") => data[start..].iter().map(|&b| f64::from(b as i8)).collect(),
        _ => data[start..].chunks_exact(2).map(|b| f64::from(i16::from_le_bytes([b[0], b[1]]))).collect(),
    };
    let level = |v: &[f64]| (v.iter().map(|x| x * x).sum::<f64>() / v.len() as f64).sqrt();
    let parts = values.chunks(values.len().div_ceil(40).max(1)).map(|v| format!("{:.2}", level(v)));
    format!("{} bytes: {}\n", data.len(), parts.collect::<Vec<_>>().join(" "))
}
/// The metadata without the lines that hold the time of the run.
fn without_times(meta: &[u8]) -> String {
    let text = String::from_utf8_lossy(meta);
    text.lines().filter(|l| !l.contains("core:datetime")).map(|l| l.to_string() + "\n").collect()
}

struct Random(u64);
impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) as usize % n
    }
    fn pick<'a>(&mut self, all: &[&'a str]) -> &'a str {
        all[self.below(all.len())]
    }
}

/// A configuration file with right and wrong lines.
fn random_config(r: &mut Random) -> String {
    const KEYS: &[&str] = &[
        "recording.folder",
        "recording.name",
        "snapshot.folder",
        "siggen.folder",
        "siggen.name",
        "audio.folder",
        "recording.format",
        "recording.sample",
        "recording.max_seconds",
        "siggen.format",
        "siggen.sample",
        "blue.type",
        "blue.frame_size",
        "export.band_sample",
        "fft.size",
        "fft.window",
        "fft.overlap_pct",
        "display.colormap",
        "display.db_min",
        "display.db_max",
        "live.fft_size",
        "live.window",
        "live.avg",
        "live.rows_per_sec",
        "live.max_columns",
        "live.history_rows",
        "live.density",
        "live.density_decay",
        "gpu",
        "gpu.device",
        "ui.scale",
        "ui.geometry",
        "log.folder",
        "zmq.address",
        "zmq.ttl",
        "zmq.format",
        "publish.format",
        "tx.max_gain_db",
        "tx.allow",
        "sdr.default",
        "fft.sise",
        "Live.AVG",
        "recording",
        "",
    ];
    const FIELDS: &[&str] = &[
        "type",
        "type",
        "type",
        "serial",
        "args",
        "fc",
        "rate",
        "gain_db",
        "ref_level_dbm",
        "bandwidth",
        "agc",
        "ext_ref",
        "bias_tee",
        "port",
        "ref",
        "channel",
        "ppm",
        "atten",
        "amp",
        "direct_sampling",
        "typ",
    ];
    const VALUES: &[&str] = &[
        "auto",
        "on",
        "off",
        "0",
        "1",
        "2",
        "-1",
        "3",
        "10",
        "20",
        "16",
        "50",
        "1024",
        "4096",
        "1000",
        "2000",
        "1e6",
        "2.4e6",
        "61.44M",
        "915 MHz",
        "10m",
        "-20",
        "-10.5",
        "0.1",
        "1e400",
        "0x10",
        "",
        "abc",
        "\"a b\"",
        "\"open",
        "\"x\" y",
        "\"q\\\"r\"",
        "#0",
        "a#b",
        "~/rec/",
        "/data/x",
        "rel/dir",
        "a/b",
        "sigmf",
        "raw",
        "BLUE",
        "native",
        "cf32",
        "ci16",
        "ci8",
        "cu8",
        "hann",
        "blackman-harris",
        "viridis",
        "turbo",
        "800x600",
        "800",
        "99999x9",
        "902e6:928e6",
        "928e6:902e6",
        "902e6:928e6, 2.4e9:2.5e9",
        "b205",
        "x310",
        "bb60",
        "rtlsdr",
        "x4",
        "usrp",
        "hackrf",
        "7",
        "TX/RX",
        "J1",
        "internal",
        "gpsdo",
        "q",
        "I",
        "192.168.1.5:5600",
        "udp://10.0.0.1",
        "239.1.2.3",
        "a b:5600",
        "10.0.0.1:99999",
        "gnuradio_sub_cf32",
        "1.5  # comment",
        "\u{e9}t\u{e9}",
    ];
    let mut text = String::new();
    for _ in 0..1 + r.below(30) {
        let key = match r.below(10) {
            0..=5 => r.pick(KEYS).to_string(),
            6 | 7 => format!("sdr.{}.{}", r.below(4), r.pick(FIELDS)),
            8 => format!("sdr.{}.{}", r.pick(&["99", "100", "01", "x", ""]), r.pick(FIELDS)),
            _ => {
                text += r.pick(&["# comment\n", "\n", "no equals\n", "  \t\n", "= 3\n", "fft.size = 256 \r\n"]);
                continue;
            }
        };
        text += &format!("{key}{}={}{}\n", r.pick(&["", " ", "   "]), r.pick(&["", " "]), r.pick(VALUES));
    }
    text
}

#[test]
fn configuration() {
    let Some(p) = Pair::new("configuration") else { return };
    let mut r = Random(1);
    // Not all of them are in the recording.
    for i in 0..if p.cpp.is_some() && std::env::var_os("WVT_RECORD").is_none() { 60 } else { 12 } {
        let text = random_config(&mut r);
        p.write("wvt.conf", &text);
        println!("file {i}:\n{text}");
        // Without a window: else C++ has the scale of the display as the default.
        p.same(&["--show-config", "--headless"]);
        p.same(&["--write-config", "-"]);
    }
    p.write("wvt.conf", "tx.allow = 902e6:928e6\ntx.max_gain_db = 20\nblue.type = 2000\ngpu = off\n");
    p.same(&[
        "--show-config",
        "--tx-allow",
        "910M:3G",
        "--tx-max-gain=30",
        "--blue-frame",
        "77",
        "--record-format=raw",
        "--scale",
        "1.3",
        "--geometry",
        "900x700",
        "--publish-ttl",
        "9",
        "--log-dir",
        "logs",
    ]);
    assert_eq!(p.same(&["--write-config"]), 2); // it exists
    assert_eq!(p.same(&["--write-config", "new/sub/a.conf"]), 0);
    assert_eq!(p.same(&["--write-config", "--force"]), 0);
    p.same_files("wvt.conf");
    assert_eq!(p.same(&["--config", "missing.conf", "--show-config"]), 2);
}

/// The mistakes and the lists: the same words and exit codes.
#[test]
fn messages() {
    let Some(p) = Pair::new("messages") else { return };
    p.write("a.cs16", vec![1; 4000]);
    p.write("short.cs16", []);
    p.write("zmq_bad.ini", "[format]\nnonsense\n");
    p.write("zmq_good.ini", "[format]\nname = Good\n[socket]\ntype = sub\naddress = tcp://127.0.0.1:5000\n");
    let lines = "
--nonsense|-r|-r abc|-c x|--rate=|-f cf99|-H -1|-H x|--chan 5|--segment 5:4|--segment x|--view 1|--scale 9
--geometry 5|--geometry 50x50|--geometry 900xq|--analyze foo|--analyze-format xml|--gpu maybe|--gpu-device 99
--write-config= --analyze-format json|--gain x|--ref-level x|--atten 5|--bb-amp 9|--usrp-channel 64|--bandwidth x
--ppm 5000|--record-format wav|--blue-type 3|--blue-frame 0|--record-sample x|--record-duration 0|--signal-opt foo=1
--signal-opt threshold=x|--publish-ttl 0|--gen x|--offset x|--sweep 1|--sweep-shape x|--sweep-step 1|--sweep-time x
--level-sweep x|--edge x|--stagger 1,x|--seed abc|--burst x|--burst 5:x|--lfm up|--lfm x:1M|--barker x|--barker 6 --gen pulsed --tx-dry-run
--play-segment x|--chain-loops -1|--dc 1|--iq x|--gen-sample cf64|--gen-sample ci16_be|--gen-duration x|--gen-pulses x
--tx-device foo|--tx-gain x|--tx-max-gain x|--tx-allow 5|--tx-allow 5:4|--extract 1|--extract-band 1|--extract-format x
--audio x|--volume x|--squelch x|--analyze-out x a.cs16|--analyze detect --analyze-out x|--analyze-format json
--analyze measure --analyze-out x --analyze-annotate a.cs16|--analyze detect --analyze-out x --analyze-annotate a.cs16
--extract-out x|--extract 0:1|--extract-band 0:1|--publish :5600|--audio-out x|--audio-out x missing.cs16|--no-gui
--record x|--device sim --record-on-signal|--device sim --no-gui|--device sim --no-gui --live-detect|--live-detect
--device sim --signal-opt after=1|--device sim --publish : --audio-out x|--device nope --no-gui --record x|--headless
--zmq-format good|--publish-format good|--device zmq -c 1M|--device zmq --gain 5|--device zmq:a.b.c:99999
--device zmq --zmq-format bad|--device zmq --zmq-format none|--device zmq:127.0.0.1:15999 --publish 127.0.0.1:15999
--device sim --publish 10.0.0.300 --no-gui|--device sim --publish x --publish-format bad|--list-zmq-formats
--gen cw --play a.cs16 --sweep 1:2 --tx|--chain a --sweep 1:2|--chain missing.json|--chain-add missing.cs16 --tx-dry-run
--chain-add a.cs16:0|--chain-add a.cs16@x|--chain-add a.cs16:99999999999|--gen-out x --tx|--gen cw --gen-pulses 5 --gen-out x
--gen pulsed --pri 1u --pw 5u --gen-out x|--play missing.cs16 --gen-out x|--play a.cs16 -r 1M --tx-dry-run
--gen cw -c 915M -r 1M --tx-gain 10 --tx-max-gain 20 --tx-allow 902M:928M --tx-dry-run
--gen cw -c 927.8M -r 1M --tx-allow 902M:928M --tx-dry-run|--gen cw -c 1G --tx-gain 30 --tx-max-gain 20 --tx-dry-run
--gen pulsed --lfm up:2M -r 10M --tx-device skiq:#0 --tx-antenna J1 --gen-duration 3 --tx-dry-run
--gen pulsed --stagger 1m,2m --burst 5:1m --barker 13 --snr 20 --usrp-channel 1 --tx-args addr=1.2.3.4 --tx-dry-run
--sweep -100k:100k --level-sweep -40:0 --tx-dry-run|--sweep-step 10k:1m --drift 5 --tx-dry-run
--chain-add a.cs16@250k:3 --chain-add a.cs16 --chain-loops 2 -r 1M --tx-dry-run|--gen playback --tx-dry-run
--analyze measure --analyze-out - missing.cs16|--analyze measure --analyze-out - short.cs16
--analyze spectrum --analyze-opt nfft=7 --analyze-out - a.cs16|--analyze measure --analyze-out - --segment 9:10 a.cs16
--extract-out x --extract 5:6 -r 1M a.cs16|--extract-out x --suppress no.json a.cs16|--extract-out x --extract-band 5:4 a.cs16
--segment 0:-1 --analyze measure --analyze-out a.cs16 a.cs16|--log-dir|--config|--config-dir nowhere";
    let mut n = 0;
    for line in lines.split(['\n', '|']).filter(|l| !l.is_empty()) {
        p.same(&line.split(' ').collect::<Vec<_>>());
        n += 1;
    }
    println!("{n} command lines");
}

/// The generator writes the same files, and the runs that read them agree.
#[test]
fn files() {
    let Some(p) = Pair::new("files") else { return };
    for (name, line) in [
        ("g1", "--gen cw -r 1M -c 915M --gen-duration 0.01 --gen-sample ci16"),
        ("g2", "--gen pulsed -r 10M -c 1G --pri 100u --pw 10u --gen-pulses 100 --gen-annotate --gen-sample ci16"),
        (
            "g3",
            "--gen pulsed -r 4M --stagger 100u,150u --lfm up:1M --gen-duration 5m --gen-sample ci8 --record-format raw",
        ),
        ("g4", "--sweep -200k:200k --sweep-time 1m -r 1M --gen-pulses 5 --gen-sample cu8 --record-format raw"),
    ] {
        let mut args: Vec<&str> = line.split(' ').collect();
        args.extend(["--gen-out", name]);
        assert_eq!(p.same(&args), 0);
        p.same_files(name);
    }
    // One input for both from here on.
    let gen =
        "--gen pulsed -r 1M -c 100M --pri 1m --pw 200u --snr 30 --gen-duration 0.2 --gen-sample ci16 --gen-out in";
    p.same(&gen.split(' ').collect::<Vec<_>>());
    p.same_files("in");
    let [c, r] = &p.dirs;
    for e in fs::read_dir(r.path()).unwrap().map(|e| e.unwrap().path()) {
        let name = e.file_name().unwrap().to_str().unwrap().to_string();
        if let Some(end) = name.strip_prefix("in_").and_then(|n| n.rsplit_once('.')) {
            let to = format!("in.{}", end.1);
            fs::copy(&e, c.path().join(&to)).unwrap();
            fs::rename(&e, r.path().join(&to)).unwrap();
        }
    }
    const IN: &str = "in.sigmf-meta";
    for (out, line) in [
        ("x1", "--extract 0.05:0.1"),
        ("x2", "--segment 0.01:0.15 --record-format raw"),
        ("x3", "--record-format blue --blue-type 2000 --blue-frame 100"),
    ] {
        let mut args = vec!["--extract-out", out, IN];
        args.extend(line.split(' '));
        assert_eq!(p.same(&args), 0);
        if out == "x3" {
            // The time code of the recording is in the header.
            let files = p.files(out);
            if let Some(c) = &files.cpp {
                assert_eq!((c[0].1.len(), &c[0].1[512..]), (files.rust[0].1.len(), &files.rust[0].1[512..]));
            }
            p.near_files(out, files);
        } else {
            p.same_files(out);
        }
        assert_eq!(p.same(&args), 2, "the file exists");
    }
    p.write("rules.json", "{\"detect\": {\"threshold_db\": 12}, \"rules\": {}, \"attenuation_db\": 30}\n");
    assert_eq!(p.same(&["--extract-out", "sup", "--suppress", "rules.json", IN]), 0);
    near_samples(&p, "sup", 0, 1);
    assert_eq!(p.same(&["--extract-out", "band", "--extract-band", "99.9M:100.2M", "--extract-format", "ci16", IN]), 0);
    near_samples(&p, "band", 0, 1);
    assert_eq!(p.same(&["--audio", "am", "--audio-out", "a.wav", "--chan", "100k:20k", IN]), 0);
    // While AM starts, the level that it divides by is almost 0, and C++ itself gives other
    // samples after a change in the last bit of its input.
    near_samples(&p, "a.wav", 44, 8);

    for kind in [
        "measure",
        "spectrum",
        "histogram",
        "constellation",
        "pulses",
        "correlation",
        "symbols",
        "cyclo",
        "demod",
        "detect",
        "phasenoise",
        "rangedoppler",
    ] {
        for more in [&[][..], &["--analyze-format", "json"], &["--chan", "100k:300k", "--view", "0.01:0.1"]] {
            let mut args = vec!["--analyze", kind, "--analyze-out", "-", IN];
            args.extend(more);
            let text = p.same_run(&args).map(|o| String::from_utf8(o.stdout).unwrap());
            let what = format!("{args:?}");
            if let Some(c) = &text.cpp {
                near_text(c, &text.rust, &what);
            }
            // Of a long list, the recording has only some lines, and of a long line its start.
            let start = |l: &str| {
                let n = l.split(',').count();
                l.split(',').take(100).collect::<Vec<_>>().join(",") + &format!(" ({n} fields)\n")
            };
            let part = |t: String| {
                let (n, each) = (t.lines().count(), t.lines().count().div_ceil(60));
                let some = t.lines().enumerate().filter(|(k, _)| *k < 30 || k % each == 0);
                format!("{n} lines\n") + &some.map(|(_, l)| start(l)).collect::<String>()
            };
            let text = text.map(part);
            near_text(&p.of_cpp(&what, text.cpp), &text.rust, &what);
        }
    }
    assert_eq!(
        p.same_run(&["--analyze", "detect", "--analyze-out", "d.json", "--analyze-annotate", IN]).rust.status.code(),
        Some(0)
    );
}

/// The files with 16-bit samples after `header` bytes, within `most` steps.
#[track_caller]
fn near_samples(p: &Pair, prefix: &str, header: usize, most: i32) {
    let files = p.files(prefix);
    if let Some(c) = &files.cpp {
        let (a, b) = (&c[0].1, &files.rust[0].1);
        assert_eq!((a.len(), &a[..header]), (b.len(), &b[..header]));
        let v = |s: &[u8]| -> Vec<_> {
            s[header..].chunks_exact(2).map(|c| i32::from(i16::from_le_bytes([c[0], c[1]]))).collect()
        };
        let worst = v(a).iter().zip(v(b)).map(|(a, b)| (a - b).abs()).max().unwrap_or(0);
        assert!(worst <= most, "samples differ by up to {worst}");
    }
    p.near_files(prefix, files);
}

/// The same words; numbers may differ in their last digits, as the FFT libraries do. What the
/// channel filter leaves outside its band is rounding noise, below -130 dB.
#[track_caller]
fn near_text(a: &str, b: &str, what: &str) {
    assert_eq!(a.lines().count(), b.lines().count(), "lines of {what}");
    // A sample at the edge of a histogram bin can fall on either side.
    let least = if what.contains("histogram") { 2.0 } else { 0.02 };
    for (a, b) in a.lines().zip(b.lines()) {
        let split = |l: &str| -> Vec<String> {
            l.split([',', ' ', '=', ':', '[', ']', '{', '}', '(', ')', ';']).map(String::from).collect()
        };
        let (x, y) = (split(a), split(b));
        let near = |(x, y): (&String, &String)| {
            x == y
                || matches!((x.parse::<f64>(), y.parse::<f64>()),
                    (Ok(p), Ok(q)) if p.max(q) < -130.0 && what.contains("\"--chan\"") || (p - q).abs() <= if x.contains('.') { 0.02 } else { least } + 1e-3 * p.abs().max(q.abs()))
        };
        assert!(x.len() == y.len() && x.iter().zip(&y).all(near), "{what}:\nC++  {a}\nRust {b}");
    }
}

// ---- the stream ----------------------------------------------------------------------

struct Running(Option<Child>);
impl Running {
    fn output(mut self) -> Output {
        self.0.take().unwrap().wait_with_output().unwrap()
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        if let Some(c) = &mut self.0 {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// A message format of config/ and the tuning of a stream that fits it.
#[derive(Debug, Clone, Copy)]
struct Format {
    name: &'static str,
    fc: &'static str,
    rate: usize,
}

/// The publisher streams the simulator for 4 s; the subscriber records 1 s of it. False: UDP lost
/// some of it, which the subscriber reports.
fn stream(publisher: &Path, subscriber: &Path, address: &str, format: Option<Format>) -> bool {
    let dir = tempfile::tempdir().unwrap();
    let start = |program: &Path, args: &[&str]| {
        let mut c = command(program, dir.path(), args);
        Running(Some(c.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap()))
    };
    let (fc, rate) = format.map_or(("100000000", 1_000_000), |f| (f.fc, f.rate));
    let (rate_text, device) = (rate.to_string(), format!("zmq:{address}"));
    let mut p = vec!["--device", "sim", "-c", fc, "-r", &rate_text, "--publish", address, "--no-gui"];
    p.extend(["--record", "pub", "--record-duration", "4"]);
    let mut s = vec!["--device", &device, "--no-gui", "--record", "sub", "--record-duration", "1"];
    let (mut kind, mut sample) = ("ci16_le", 4);
    if let Some(Format { name, .. }) = format {
        let file = format!("zmq_{name}.ini");
        let config = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../config");
        fs::copy(config.join(&file), dir.path().join(&file)).unwrap();
        // Some formats have float samples or another byte order.
        p.extend(["--publish-format", name, "--record-sample", "cf32"]);
        s.extend(["--zmq-format", name, "--record-sample", "cf32"]);
        (kind, sample) = ("cf32_le", 8);
    }
    let publisher = start(publisher, &p);
    let subscriber = start(subscriber, &s).output();
    let publisher = publisher.output();
    let text = format!(
        "{address} {format:?}\npublisher: {}\nsubscriber: {}",
        String::from_utf8_lossy(&publisher.stderr),
        String::from_utf8_lossy(&subscriber.stderr)
    );
    assert!(publisher.status.success() && subscriber.status.success(), "{text}");
    let gaps = |o: &Output| (1..10).any(|n| String::from_utf8_lossy(&o.stderr).contains(&format!("gaps {n}")));
    if address.starts_with("udp:") && gaps(&subscriber) && !gaps(&publisher) {
        return false;
    }
    assert!(!gaps(&publisher) && !gaps(&subscriber), "{text}");
    let read = |prefix: &str, end: &str| {
        let mut all = fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().path());
        let is =
            |p: &PathBuf| p.file_name().unwrap().to_str().is_some_and(|n| n.starts_with(prefix) && n.ends_with(end));
        fs::read(all.find(is).unwrap_or_else(|| panic!("no {prefix}*{end}\n{text}"))).unwrap()
    };
    let (sent, got) = (read("pub_", ".sigmf-data"), read("sub_", ".sigmf-data"));
    assert_eq!(got.len(), rate * sample, "{text}");
    // It is what the publisher recorded, bit for bit and without a hole.
    let find = |all: &[u8], start: &[u8]| {
        all.windows(64).step_by(sample).position(|w| w == &start[..64]).map(|at| at * sample)
    };
    // It publishes a little before it records: the subscriber can have the earlier samples too.
    let (sent, got) = match find(&sent, &got) {
        Some(at) => (&sent[at..], &got[..]),
        None => (&sent[..], &got[find(&got, &sent).unwrap_or_else(|| panic!("other samples\n{text}"))..]),
    };
    let same = sent.len().min(got.len());
    assert!(same > rate * sample / 2 && sent[..same] == got[..same], "the samples differ\n{text}");
    let meta = String::from_utf8(read("sub_", ".sigmf-meta")).unwrap();
    for want in [&format!("\"core:sample_rate\": {rate}"), &format!("\"core:frequency\": {fc}"), kind] {
        assert!(meta.contains(want), "no {want} in {meta}");
    }
    true
}

/// A free port of this computer, as good as one can know it.
fn port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}
/// The streams are in real time: with all of them at once, a busy computer loses samples.
static STREAMS: [Mutex<()>; 2] = [Mutex::new(()), Mutex::new(())];
static NEXT_STREAM: AtomicUsize = AtomicUsize::new(0);

fn both_ways(scheme: &str, format: Option<Format>) {
    let turn = &STREAMS[NEXT_STREAM.fetch_add(1, Ordering::Relaxed) % STREAMS.len()];
    let _turn = turn.lock().unwrap_or_else(PoisonError::into_inner);
    let rust = Path::new(RUST);
    let pairs = match &cpp() {
        Some(cpp) => vec![(cpp.clone(), rust.into()), (rust.into(), cpp.clone())],
        None => vec![(PathBuf::from(rust), PathBuf::from(rust))],
    };
    for (from, to) in &pairs {
        // UDP sends nothing twice: a busy computer can lose some.
        let whole = (0..4).any(|_| stream(from, to, &format!("{scheme}127.0.0.1:{}", port()), format));
        assert!(whole, "UDP lost samples four times");
    }
}

#[test]
fn stream_tcp() {
    both_ways("", None);
}
#[test]
fn stream_udp() {
    both_ways("udp://", None);
}
#[test]
fn stream_header_format() {
    both_ways("", Some(Format { name: "example_header", fc: "100000000", rate: 1_000_000 }));
}
#[test]
fn stream_protobuf_format() {
    both_ways("", Some(Format { name: "protobuf_iq", fc: "100000000", rate: 1_000_000 }));
}
#[test]
fn stream_push_pull_format() {
    both_ways("", Some(Format { name: "raw_pull_ci16", fc: "433920000", rate: 1_000_000 }));
}
#[test]
fn stream_plain_format() {
    both_ways("", Some(Format { name: "gnuradio_sub_cf32", fc: "100000000", rate: 2_000_000 }));
}

/// Both programs with a simulated radio: the same lists, messages and metadata. `good` are
/// options that record, `bad` those that end with an error.
#[cfg(any(feature = "rtlsdr-sim", feature = "bb60-sim", feature = "uhd-sim", feature = "skiq-sim"))]
fn radio(p: &Pair, driver: &str, good: &[&[&str]], bad: &[&[&str]]) {
    let radios = |o: Output| {
        let text = String::from_utf8(o.stdout).unwrap();
        text.lines().filter(|l| l.starts_with(driver)).map(String::from).collect::<Vec<_>>()
    };
    let list = p.run(&["--list-devices"]).map(radios).map(|l| l.join("\n"));
    assert!(list.rust.contains("[config sdr.0]"), "{}", list.rust);
    p.agree("the radios", list);
    for (k, options) in good.iter().chain(bad).enumerate() {
        let prefix = format!("r{k}_");
        let mut args = vec!["-v", "--no-gui", "--record", &prefix, "--record-duration", "0.2"];
        args.extend(*options);
        let out = p.run(&args);
        let text = |o: &Output| String::from_utf8_lossy(&o.stderr).into_owned();
        assert_eq!(out.rust.status.success(), k < good.len(), "{args:?}: {}", text(&out.rust));
        // What the driver and the device layer say, without the times
        let masked = |l: &str| match l.strip_suffix(" ms").and_then(|l| l.rsplit_once(' ')) {
            Some((start, _)) => format!("{start} # ms"),
            None => l.to_string(),
        };
        let device = |o: Output| {
            let part = |l: &str| ["device:", "main:", &format!("{driver}:")].iter().find_map(|p| l.find(p));
            let lines = text(&o);
            let lines = lines.lines().filter(|l| !l.contains("arguments")).filter_map(|l| part(l).map(|at| &l[at..]));
            let lines = lines.filter(|l| l.contains("device:") || l.contains(driver)).map(masked);
            format!("exit code {:?}\n{}", o.status.code(), lines.collect::<Vec<_>>().join("\n"))
        };
        p.agree(&args.join(" "), out.map(device));
        // The samples begin at another moment of the stream, so only their number is the same.
        let files = p.files(&prefix);
        assert_eq!(files.rust.len(), if k < good.len() { 2 } else { 0 }, "{args:?}");
        let show = |(name, data): (String, Vec<u8>)| match name.ends_with("-meta") {
            true => format!("{name}\n{}", without_times(&data)),
            false => format!("{name} {}\n", data.len()),
        };
        p.agree("its files", files.map(|f| f.into_iter().map(show).collect()));
    }
}

/// The calls to the simulated library of rust/sim are the same too.
#[test]
#[cfg(feature = "rtlsdr-sim")]
fn rtlsdr() {
    let calls = "calls.txt"; // in the folder of each program
    std::env::set_var("WVT_RTLSDR_SIM", "A1,B2,-");
    std::env::set_var("WVT_RTLSDR_SIM_LOG", calls);
    let Some(p) = Pair::new("rtlsdr") else { return };
    p.write(
        "wvt.conf",
        "sdr.0.type = rtlsdr\nsdr.0.serial = B2\nsdr.0.fc = 433.92e6\nsdr.0.rate = 1.024e6\nsdr.0.gain_db = 20\n\
         sdr.0.ppm = 7\nsdr.0.bias_tee = on\nsdr.0.direct_sampling = i\nsdr.default = 0\n",
    );
    let good: &[&[&str]] = &[
        &[],
        &["--device", "rtlsdr"],
        &["--device", "rtlsdr:B2", "--ppm", "-3", "--gain", "auto", "--direct-sampling", "Q"],
        &["--device", "rtlsdr:2", "-r", "3.2M", "-c", "868M", "--bias-tee", "--record-sample", "cf32"],
    ];
    let bad: &[&[&str]] =
        &[&["--device", "rtlsdr:x"], &["--device", "rtlsdr", "-r", "5M"], &["--device", "rtlsdr", "-c", "3G"]];
    radio(&p, "rtlsdr", good, bad);
    let text = p.files(calls).map(|f| String::from_utf8_lossy(&f[0].1).into_owned());
    assert!(text.rust.contains("set_freq_correction("), "{}", text.rust);
    p.agree("the calls", text);
}

#[test]
#[cfg(feature = "bb60-sim")]
fn bb60() {
    let Some(p) = Pair::new("bb60") else { return };
    p.write(
        "wvt.conf",
        "sdr.0.type = bb60\nsdr.0.fc = 100.1e6\nsdr.0.rate = 2.5e6\nsdr.0.ref_level_dbm = -10\nsdr.0.atten = 20\n\
         sdr.0.amp = 1\nsdr.0.ext_ref = on\nsdr.0.bandwidth = 1e6\nsdr.default = 0\n",
    );
    let bb = |more: &[&'static str]| [&["--device", "bb"], more].concat();
    let good = [
        vec![],
        bb(&[]),
        bb(&["-r", "9M", "--bandwidth", "50M", "--atten", "auto", "--bb-amp", "3"]),
        bb(&["-r", "1.25M", "--ref-level", "-30", "-c", "2.4G", "--no-config"]),
        bb(&["--no-config"]),
    ];
    let bad = [bb(&["--gain", "auto"]), bb(&["-c", "7G"]), vec!["--device", "bb:12"], vec!["--device", "bb:abc"]];
    let options = |all: &[Vec<&'static str>]| all.iter().map(|o| o.clone().leak() as &[_]).collect::<Vec<_>>();
    radio(&p, "bb", &options(&good), &options(&bad));
}

#[test]
#[cfg(feature = "skiq-sim")]
fn sidekiq() {
    let Some(p) = Pair::new("sidekiq") else { return };
    p.write(
        "wvt.conf",
        "sdr.0.type = m2\nsdr.0.fc = 100.1e6\nsdr.0.rate = 2e6\nsdr.0.gain_db = 20\nsdr.0.port = J1 (RX A1)\n\
         sdr.0.bandwidth = 1e6\nsdr.default = 0\n",
    );
    let skiq = |more: &[&'static str]| [&["--device", "skiq"], more].concat();
    let good = [
        vec![],
        skiq(&[]),
        vec!["--device", "skiq:WVT01", "--antenna", "j1 (trx a1)", "--gain", "auto", "-c", "433.92M"],
        vec!["--device", "skiq:#0", "--no-config", "-r", "1M", "--gain", "10.4"],
        skiq(&["--no-config"]),
    ];
    let bad = [skiq(&["--antenna", "J9"]), skiq(&["-c", "7G"]), skiq(&["--ext-ref"]), vec!["--device", "skiq:#7"]];
    let options = |all: &[Vec<&'static str>]| all.iter().map(|o| o.clone().leak() as &[_]).collect::<Vec<_>>();
    radio(&p, "skiq", &options(&good), &options(&bad));
}

/// --tx with the simulated card: the same words, without the counts of a run.
#[test]
#[cfg(feature = "skiq-sim")]
fn transmit() {
    let Some(p) = Pair::new("transmit") else { return };
    let recording = ["--gen", "cw", "-r", "1M", "-c", "100M", "--gen-duration", "0.1", "--gen-out", "rec"];
    p.same(&recording);
    p.both(|_, d| {
        let find = |end: &str| {
            let all = fs::read_dir(d).unwrap().map(|e| e.unwrap().path());
            all.into_iter().find(|f| f.to_str().unwrap().ends_with(end)).unwrap()
        };
        for end in [".sigmf-data", ".sigmf-meta"] {
            fs::rename(find(end), d.join(format!("rec{end}"))).unwrap();
        }
    });
    let base = ["-v", "--tx", "--tx-device", "skiq", "-c", "100M", "-r", "1M", "--gen-duration", "0.5"];
    let chain = ["--chain-add", "rec.sigmf-data", "--chain-loops", "2"];
    let runs: [(i32, &[&str]); 12] = [
        (0, &["--gen", "cw", "--tx-confirm", "--tx-gain", "12.3"]),
        (0, &["--gen", "pulsed", "--tx-confirm", "--tx-antenna", "j1 (trx a1)", "--offset", "100k"]),
        (0, &["--tx-confirm", "--tx-args", "WVT01", "--tx-allow", "99M:101M", "--tx-max-gain", "10"]),
        (0, &[&chain[..], &["--tx-confirm"]].concat()),
        (2, &["--gen", "cw"]),
        (2, &["--gen", "cw", "--tx-confirm", "--tx-allow", "200M:300M"]),
        (2, &["--gen", "cw", "--tx-confirm", "--tx-gain", "20", "--tx-max-gain", "10"]),
        (1, &["--gen", "cw", "--tx-confirm", "--tx-gain", "12.2", "--tx-max-gain", "12.2"]),
        (1, &["--gen", "cw", "--tx-confirm", "--tx-antenna", "J9"]),
        (1, &["--gen", "cw", "--tx-confirm", "--tx-args", "NOPE1"]),
        (1, &["--gen", "cw", "--tx-confirm", "--ext-ref"]),
        (1, &["--gen", "cw", "--tx-confirm", "-c", "7G"]),
    ];
    for (code, more) in runs {
        let args = [&base[..], more].concat();
        let out = p.run(&args);
        let text = |o: &Output| String::from_utf8_lossy(&o.stderr).into_owned();
        assert_eq!(out.rust.status.code(), Some(code), "{args:?}\n{}", text(&out.rust));
        println!("{args:?}\n{}", text(&out.rust));
        let said = |o: Output| {
            // From the component on, and up to the counts
            let part = |l: &str| ["tx: ", "skiq: ", "wvt: ", "main: "].iter().filter_map(|c| l.find(c)).min();
            let line = |l: &str| part(l).map(|at| l[at..].split(" (sent").next().unwrap().to_string());
            let all = text(&o).lines().filter_map(line).collect::<Vec<_>>();
            let all = all.into_iter().filter(|l| !l.contains("arguments") && !l.contains("samples sent"));
            let all = all.collect::<Vec<_>>().join("\n");
            format!("exit code {:?}\n{all}\n{}", o.status.code(), String::from_utf8_lossy(&o.stdout))
        };
        p.agree(&args.join(" "), out.map(said));
    }
}

#[test]
#[cfg(feature = "uhd-sim")]
fn usrp() {
    let Some(p) = Pair::new("usrp") else { return };
    p.write(
        "wvt.conf",
        "sdr.0.type = b205\nsdr.0.fc = 100.1e6\nsdr.0.rate = 2e6\nsdr.0.gain_db = 20\nsdr.0.port = RX2\n\
         sdr.0.bandwidth = 1e6\nsdr.default = 0\n",
    );
    let uhd = |more: &[&'static str]| [&["--device", "uhd"], more].concat();
    let good = [
        vec![],
        uhd(&[]),
        vec!["--device", "uhd:serial=31A2B3C", "--antenna", "TX/RX", "--gain", "auto", "-c", "433.92M"],
        uhd(&["--no-config", "-r", "1M", "--gain", "90"]),
        uhd(&["--no-config"]),
    ];
    let bad = [
        uhd(&["--antenna", "J9"]),
        uhd(&["-c", "7G"]),
        uhd(&["--usrp-channel", "1"]),
        vec!["--device", "uhd:serial=9"],
    ];
    let options = |all: &[Vec<&'static str>]| all.iter().map(|o| o.clone().leak() as &[_]).collect::<Vec<_>>();
    radio(&p, "uhd", &options(&good), &options(&bad));

    let tx = ["--tx", "--gen", "cw", "-c", "100M", "-r", "1M", "--gen-duration", "0.3", "--tx-confirm"];
    for (code, more) in [
        (0, &["--tx-gain", "12.3"][..]),
        (0, &["--tx-args", "type=b200", "--tx-antenna", "TX/RX"]),
        (1, &["--tx-gain", "12.2", "--tx-max-gain", "12.2"]),
        (1, &["--tx-antenna", "J9"]),
        (1, &["--usrp-channel", "1"]),
        (1, &["-c", "7G"]),
    ] {
        let args = [&tx[..], more].concat();
        let said = |o: Output| {
            let all = String::from_utf8_lossy(&o.stderr).into_owned();
            let all = all.lines().map(|l| l.split(" (sent").next().unwrap()).collect::<Vec<_>>().join("\n");
            format!("exit code {:?}\n{all}\n{}", o.status.code(), String::from_utf8_lossy(&o.stdout))
        };
        let out = p.run(&args);
        assert_eq!(out.rust.status.code(), Some(code), "{args:?}");
        p.agree(&args.join(" "), out.map(said));
    }
}

/// The viewer, drawn in memory: a session says all that it shows.
#[cfg(feature = "window")]
#[test]
fn viewer_sessions() {
    let Some(p) = Pair::new("viewer_sessions") else { return };
    let mut r = Random(5);
    let noise: Vec<u8> = (0..400_000).map(|_| r.below(256) as u8).collect();
    p.write("noise.cs8", noise);
    let read = |name: &str| {
        p.both(|_, dir| {
            // The whole path: the folder for temporary files is not the same on every computer.
            let text = fs::read_to_string(dir.join(name)).unwrap();
            let whole = dir.canonicalize().unwrap();
            text.replace(whole.to_str().unwrap(), "DIR").replace(dir.to_str().unwrap(), "DIR")
        })
    };
    let same_view = |name: &str| p.agree(name, read(name));
    let file = ["-f", "ci8", "-r", "1M", "-c", "433.92M", "noise.cs8"];
    let rules = r#"{"detect": {"nfft": 512, "gap_s": 0.002}, "rules": {"bw_hz": {"lo": 1000, "hi": 2e5}, "sk": {"lo": -1, "hi": 0.5}},
        "attenuation_db": "full", "nfft": 2048, "method": "cancel", "shaped": false}"#;
    p.write("rules.json", rules);
    p.write("bad.json", r#"{"rules": {"width": {}}}"#);
    let cases: [&[&str]; 19] = [
        &[],
        &["--view", "0.01:0.02", "--chan", "100k:50k"],
        &["--segment", "0.05:-1"],
        &["--segment", "0.05:0.1", "--view", "0:0.06"],
        &["--view", "0.5:0.6", "--chan", "-1M:20M"],
        // The Analysis window, which is also in the sessions without it.
        &["--analyze", "measure"],
        &["--analyze", "spectrum", "--analyze-opt", "nfft=1000,window=flattop,overlap=75,density=1,density-step=2"],
        &["--analyze", "histogram", "--analyze-opt", "bins=77,max-samples=20000,cursors=1,bits=hex"],
        &["--analyze", "constellation", "--analyze-opt", "carrier=1.5k,power=8,rate=9600,t0=0.1,smooth=9"],
        &["--analyze", "pulses", "--analyze-opt", "threshold=9,hysteresis=2,min-width=1u,smooth=4"],
        &["--analyze", "correlation", "--analyze-opt", "threshold=0.7"],
        &["--analyze", "symbols", "--analyze-opt", "method=envelope,rate=10k,trace=am,power=2,cursors=1"],
        &["--analyze", "phasenoise", "--analyze-opt", "per-decade=50,offsets=100:10k"],
        &["--analyze", "cyclo", "--analyze-opt", "np=32,blocks=128"],
        &["--analyze", "demod", "--analyze-opt", "mode=qpsk,rate=20k,differential=1,loop=0.1,bits=raster"],
        &["--analyze", "detect", "--analyze-opt", "nfft=512,threshold=12,gap-time=1m,min-bw=2k"],
        &["--analyze", "rangedoppler"],
        &["--suppress", "rules.json"],
        &["--suppress", "bad.json"],
    ];
    for (k, more) in cases.into_iter().enumerate() {
        let name = format!("s{k}.json");
        let mut args = vec!["--headless", "--session-out", &name];
        args.extend(file.iter().chain(more));
        assert_eq!(p.same(&args), 0);
        same_view(&name);
    }

    // Each program opens the session of the other, with all its settings changed.
    let mut s = read("s1.json").rust;
    for (from, to) in [
        ("\"nfft\": 1024", "\"nfft\": 256"),
        ("\"overlap_pct\": 50", "\"overlap_pct\": 75"),
        ("\"colormap\": \"Viridis\"", "\"colormap\": \"Plasma\""),
        ("\"relative_freq\": false", "\"relative_freq\": true"),
        ("\"pm_mode\": 1", "\"pm_mode\": 2"),
        ("\"squelch\": false", "\"squelch\": true"),
        ("\"time\": false", "\"time\": true"),
        ("\"auto_db\": true", "\"auto_db\": false"),
        ("\"region\": \"view\"", "\"region\": \"bookmark\""),
        ("\"tab\": \"measure\"", "\"tab\": \"histogram\""),
        ("\"overlap\": 0.5", "\"overlap\": 7"),
        ("\"density_log\": true", "\"density_log\": false"),
        ("\"show\": \"I\"", "\"show\": \"FM\""),
        ("\"carrier\": \"x^N peak\"", "\"carrier\": \"Mean frequency\""),
        ("\"blocks\": 1024", "\"blocks\": 1025"),
        ("\"view\": \"text\"", "\"view\": \"raster\""),
        ("\"pattern\": \"\"", "\"pattern\": \"0xA5 01\""),
        ("\"reference\": \"mean\"", "\"reference\": \"pulse\""),
        ("\"per_decade\": 20", "\"per_decade\": 1"),
        ("\"scope\": \"view\"", "\"scope\": \"segment\""),
        ("\"show_others\": true", "\"show_others\": false"),
        ("\"layout\": 0", "\"layout\": 2"),
        ("\"pct\": 5", "\"pct\": 2000"),
        ("\"sk_tol\": 0.3", "\"sk_tol\": 0.4"),
        ("\"attenuation_db\": 40", "\"attenuation_db\": 33"),
        ("\"bookmarks\": []", "\"bookmarks\": [{\"name\": \"here\", \"t0_s\": 0.01, \"t1_s\": 0.02}]"),
    ] {
        assert!(s.contains(from), "no {from} in {s}");
        s = s.replacen(from, to, 1);
    }
    p.write("changed.json", s);
    assert_eq!(p.same(&["--headless", "--session-out", "again.json", "changed.json"]), 0);
    same_view("again.json");

    assert_eq!(p.same(&["--headless", "--session-out", "again.json", "changed.json"]), 1, "it is not replaced");
    assert_eq!(p.same(&["--headless", "--session-out", "none.json", "missing.cs8"]), 1);
}

/// The same recordings, up to the rounding of the last digit. The random numbers are those of
/// libc++: with the library of GCC, the C++ iqgen makes others.
#[test]
fn iqgen() {
    let Some(p) = Pair::new("iqgen") else { return };
    let cpp = p.cpp.as_ref().map(|p| p.with_file_name("iqgen"));
    // It takes all of a processor: not next to a stream.
    let _turns = STREAMS.each_ref().map(|turn| turn.lock().unwrap_or_else(PoisonError::into_inner));
    let rust = Path::new(env!("CARGO_BIN_EXE_iqgen"));
    let more = ["--rate", "1.9e6", "--dur", "1.3", "--fc", "433.92e6"];
    for (name, args) in [
        ("a.sigmf-data", &["--fmt", "ci16"][..]),
        ("b.sigmf-data", &[]),
        ("c.cs8", &[]),
        ("d.cu8", &[]),
        ("e.sigmf-data", &["--fmt", "ci8"]),
    ] {
        let run = |program: &Path| {
            let dir = p.dirs[0].path();
            let out = Command::new(program).current_dir(dir).arg(name).args(args).args(more).output().unwrap();
            assert!(out.status.success());
            let meta = fs::read_to_string(dir.join(name.replace("-data", "-meta"))).unwrap_or_default();
            (out.stdout, if name.contains("sigmf") { meta } else { String::new() }, fs::read(dir.join(name)).unwrap())
        };
        let out = Both { cpp: cpp.as_deref().map(run), rust: run(rust) };
        let show = |(said, meta, data): &(Vec<u8>, String, Vec<u8>)| {
            format!("{}{meta}{} bytes", String::from_utf8_lossy(said), data.len())
        };
        p.agree(name, Both { cpp: out.cpp.as_ref().map(show), rust: show(&out.rust) });
        let (Some(a), b) = (out.cpp, out.rust) else { continue };
        if cfg!(target_os = "macos") {
            let word = |v: &[u8]| -> f64 {
                match *v {
                    [x] if name.ends_with("cu8") => f64::from(x),
                    [x] => f64::from(x as i8),
                    [x, y] => f64::from(i16::from_le_bytes([x, y])),
                    [x, y, z, w] => f64::from(f32::from_le_bytes([x, y, z, w])),
                    _ => unreachable!(),
                }
            };
            let (size, most) = match (name, args) {
                ("a.sigmf-data", _) => (2, 1.0),
                ("b.sigmf-data", _) => (4, 1e-6),
                _ => (1, 1.0),
            };
            let far = a.2.chunks(size).zip(b.2.chunks(size)).position(|(x, y)| (word(x) - word(y)).abs() > most);
            assert_eq!(far, None, "{name}");
        }
    }
}
