//! The whole program from its command line, as people use it: what it writes, and what it refuses.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use wvt_common::json;

/// A folder for one test, in which the programs run.
struct Dir(tempfile::TempDir);
impl Dir {
    fn new() -> Dir {
        Dir(tempfile::tempdir().unwrap())
    }
    fn start(&self, program: &str, args: &[&str]) -> Child {
        let mut c = Command::new(program);
        for (name, _) in std::env::vars_os().filter(|(n, _)| n.to_string_lossy().starts_with("WVT")) {
            c.env_remove(name);
        }
        // No display, and no settings of the user.
        c.env_remove("DISPLAY").env_remove("WAYLAND_DISPLAY").env("HOME", self.0.path()).env("APPDATA", self.0.path());
        c.current_dir(&self.0).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        c.spawn().unwrap()
    }
    fn wvt(&self, line: &str) -> Child {
        let args: Vec<_> = ["--no-log-file", "--no-config"].into_iter().chain(line.split(' ')).collect();
        self.start(env!("CARGO_BIN_EXE_wvt-rs"), &args)
    }
    /// Runs wvt to its end; gives the exit code, the text and the messages.
    fn run(&self, line: &str) -> (i32, String, String) {
        ended(self.wvt(line).wait_with_output().unwrap())
    }
    #[track_caller]
    fn good(&self, line: &str) -> (String, String) {
        let (code, out, err) = self.run(line);
        assert_eq!(code, 0, "{line}\n{err}");
        (out, err)
    }
    /// Exit code 2 or 1, with these words in the message.
    #[track_caller]
    fn refused(&self, line: &str, words: &str) {
        let (code, out, err) = self.run(line);
        assert!((code == 2 || code == 1) && err.contains(words), "{line}: exit code {code}\n{out}{err}");
    }
    fn iqgen(&self, line: &str) {
        let args: Vec<_> = line.split(' ').collect();
        let out = self.start(env!("CARGO_BIN_EXE_iqgen"), &args).wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    /// The files that start and end so, by name.
    fn files(&self, start: &str, end: &str) -> Vec<PathBuf> {
        let all = fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().path());
        let is = |p: &PathBuf| {
            let name = p.file_name().unwrap().to_str().unwrap();
            name.starts_with(start) && name.ends_with(end)
        };
        let mut all: Vec<_> = all.filter(is).collect();
        all.sort();
        all
    }
    /// The name of the only file that starts and ends so: it has a date in it.
    #[track_caller]
    fn name(&self, start: &str, end: &str) -> String {
        let all = self.files(start, end);
        assert_eq!(all.len(), 1, "{start}*{end}: {all:?}");
        all[0].file_name().unwrap().to_str().unwrap().into()
    }
    fn at(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
    fn text(&self, name: &str) -> String {
        fs::read_to_string(self.at(name)).unwrap()
    }
    fn size(&self, name: &str) -> u64 {
        size(&self.at(name))
    }
}
fn size(p: &Path) -> u64 {
    fs::metadata(p).unwrap().len()
}
fn ended(o: Output) -> (i32, String, String) {
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap().replace('\r', "");
    (o.status.code().unwrap_or(-1), text(o.stdout), text(o.stderr))
}
/// The number just before `after` in a text.
fn number_before(text: &str, after: &str) -> Option<u64> {
    let start = &text[..text.find(after)?];
    start[start.rfind(|c: char| !c.is_ascii_digit()).map_or(0, |i| i + 1)..].parse().ok()
}

const KINDS: [&str; 12] = [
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
];
/// 10 ms of pulses of 10 us, each 100 us.
fn pulses(d: &Dir) -> String {
    d.good("--gen pulsed -r 10M -c 1G --pri 100u --pw 10u --snr 30 --gen-duration 0.01 --gen-out pul");
    d.name("pul", ".sigmf-meta")
}

#[test]
fn analysis_reports() {
    let d = Dir::new();
    let meta = pulses(&d);
    for kind in KINDS {
        d.good(&format!("{meta} --analyze {kind} --analyze-out {kind}.csv"));
        let text = d.text(&format!("{kind}.csv"));
        assert!(text.starts_with(&format!("# wvt analysis: {kind}\n")), "{text}");
        d.good(&format!("{meta} --analyze {kind} --analyze-out {kind}.json"));
        let report = json::parse(d.text(&format!("{kind}.json")).as_bytes()).unwrap();
        assert_eq!(report.string("kind"), kind);
        assert!(report.get("result").is_some_and(|r| r.is_object()), "{kind}");
    }
    // The first pulse starts at sample 0, so it has no start.
    assert!(d.text("pulses.csv").contains("# pulses=99 "));
    assert!(d.text("detect.csv").contains("\n0.000000000,0.010000000,0.01,"), "one signal of 10 ms");

    let (text, _) = d.good(&format!("{meta} --analyze measure --analyze-format json --analyze-out -"));
    assert!(json::parse(text.as_bytes()).unwrap().get("kind").is_some());
    let (code, text, _) =
        d.run(&format!("{meta} --analyze spectrum --view 0:0.000001 --analyze-format json --analyze-out -"));
    assert!(code != 0 && json::parse(text.as_bytes()).unwrap().get("error").is_some(), "a region that is too short");

    let find = "--analyze correlation --analyze-opt template=98u:112u,threshold=0.9 --analyze-out -";
    assert!(d.good(&format!("{meta} {find}")).0.contains("hits=99"));
    d.refused(&format!("{meta} --analyze spectrum --analyze-opt nfft=7 --analyze-out -"), "nfft wants");
    d.refused(&format!("{meta} --analyze spectrum --analyze-out spectrum.csv"), "does not replace");
}

#[test]
fn detected_signals_go_into_the_metadata() {
    let d = Dir::new();
    let meta = pulses(&d);
    let line = format!("{meta} --analyze detect --analyze-out - --analyze-annotate");
    d.good(&line);
    // The second run replaces the annotations of the first.
    let (report, messages) = d.good(&line);
    let signals = report.split("# signals=").nth(1).unwrap().split(' ').next().unwrap();
    assert!(messages.contains(&format!("({signals} replaced)")), "{messages}");
    let text = d.text(&meta);
    assert_eq!(text.matches("\"core:generator\": \"wvt detect\"").count().to_string(), signals);
    assert!(text.contains("\"core:sample_start\": 0, \"core:sample_count\": 100000,"), "{text}");
}

#[test]
fn blue_files() {
    let d = Dir::new();
    d.good(
        "--gen cw -r 1M -c 915M --gen-sample ci16 --gen-duration 0.01 --record-format blue --blue-type 2000 \
         --blue-frame 300 --gen-out g",
    );
    let blue = d.name("g_", ".tmp");
    assert!(fs::read(d.at(&blue)).unwrap().starts_with(b"BLUE"));
    let (_, said) = d.good(&format!("-v info --extract-out x --record-format raw {blue}"));
    for want in ["complex int16", "1 MS/s at 915 MHz", "10000 samples"] {
        assert!(said.contains(want), "no '{want}' in {said}");
    }
    assert_eq!(d.size("x.cs16"), 40000, "without the keywords after the samples");
}

#[test]
fn suppressed_signals() {
    let d = Dir::new();
    d.iqgen("in.sigmf-data --fmt ci16 --rate 1e6 --dur 0.5");
    // No rule: every signal that is found matches.
    fs::write(d.at("rules.json"), r#"{"detect": {"threshold_db": 12}, "rules": {}, "attenuation_db": 30}"#).unwrap();
    let (_, said) = d.good("-v info --extract-out out --suppress rules.json in.sigmf-meta");
    let found = number_before(&said, " signals found");
    assert!(found > Some(0) && found == number_before(&said, " match"), "{said}");
    assert!(number_before(&said, " signals suppressed") > Some(0), "{said}");
    assert_eq!(d.size("in.sigmf-data"), d.size("out.sigmf-data"));
    let meta = d.text("out.sigmf-meta");
    for want in ["wvt suppress", "\"suppress\"", "\"attenuation_db\": 30"] {
        assert!(meta.contains(want), "no {want} in {meta}");
    }
    fs::write(d.at("bad.json"), r#"{"rules": {"colour": {"lo": 1, "hi": 2}}}"#).unwrap();
    d.refused("--extract-out bad --suppress bad.json in.sigmf-meta", "unknown rule");
    assert!(d.files("bad", "-data").is_empty());
}

/// The simulated receiver has a chirp that crosses the band every 2 s. In a channel without
/// another signal, two chirps make two recordings, each with some time before and after.
#[test]
fn recordings_of_signals() {
    let d = Dir::new();
    d.good(
        "--device sim -r 2M -c 100M --chan -400k:200k --no-gui --record r --record-on-signal \
         --signal-opt before=0.2,after=0.3,count=2",
    );
    let data = d.files("r_sig000", ".sigmf-data");
    assert_eq!((data.len(), d.files("", ".sigmf-data").len(), d.files("r_", "-meta").len()), (2, 2, 2));
    for f in &data {
        assert!(size(f) >= 4_000_000, "{f:?}: less than 0.5 s");
    }
    let meta = data[0].with_extension("sigmf-meta");
    let meta = meta.file_name().unwrap().to_str().unwrap();
    let (report, _) =
        d.good(&format!("{meta} --chan -400k:200k --analyze detect --analyze-opt min-bw=20k --analyze-out -"));
    let first = &report[report.find("snr_db\n").unwrap() + 7..];
    let start: f64 = first[..first.find(',').unwrap()].parse().unwrap();
    assert!((0.1..1.0).contains(&start), "the time before the chirp is there: {report}");
    for bad in [
        "--device sim --no-gui --record-on-signal",
        "--device sim --no-gui --record x --signal-opt after=1",
        "--device sim --no-gui --record x --record-on-signal --signal-opt foo=1",
    ] {
        assert_eq!(d.run(bad).0, 2, "{bad}");
    }
}

/// One program publishes the simulator, the other records a second of it.
#[test]
fn a_stream_between_two_programs() {
    let d = Dir::new();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let address = format!("127.0.0.1:{port}");
    let publisher =
        d.wvt(&format!("--device sim -c 100M -r 1M --publish {address} --no-gui --record pub --record-duration 4"));
    let (code, _, said) = d.run(&format!("--device zmq:{address} --no-gui --record sub --record-duration 1"));
    let (other, _, published) = ended(publisher.wait_with_output().unwrap());
    assert_eq!((code, other), (0, 0), "{said}\n{published}");
    assert_eq!(d.size(&d.name("sub_", ".sigmf-data")), 4_000_000);
    assert!(!(1..10).any(|n| said.contains(&format!("gaps {n}"))), "{said}");
    let meta = d.text(&d.name("sub_", ".sigmf-meta"));
    for want in ["\"core:sample_rate\": 1000000", "\"core:frequency\": 100000000", "ci16_le"] {
        assert!(meta.contains(want), "no {want} in {meta}");
    }
}

#[test]
fn settings_and_refusals() {
    let d = Dir::new();
    assert!(d.good("--write-config -").0.contains("fft.size"));
    assert!(d.good("--show-config").0.contains("fft.size"));
    assert!(d.good("--help").0.contains("--record-on-signal"));
    d.good("--gen cw -c 915M -r 1M --tx-gain 10 --tx-max-gain 20 --tx-allow 902M:928M --tx-dry-run");
    d.refused("--gen cw -c 927.8M -r 1M --tx-allow 902M:928M --tx-dry-run", "");
    d.refused("--device zmq -c 915M --no-gui --record x", "takes the frequency, rate and gain");
    d.refused("--device zmq:127.0.0.1:15999 --publish 127.0.0.1:15999 --no-gui", "back to this wvt");
    d.refused("--device sim --publish 10.0.0.300 --no-gui", "--publish: ");
}

/// A session has all that the window shows, so that a session of it is the same.
#[cfg(feature = "window")]
#[test]
fn a_session_of_a_session() {
    let d = Dir::new();
    d.iqgen("rec.sigmf-data --fmt ci16");
    d.good(
        "--headless rec.sigmf-meta --view 0.5:0.75 --chan 150k:30k --segment 0.25:1.75 --analyze pulses \
         --analyze-opt threshold=9.5,smooth=4,nfft=8192 --session-out a.wvtsession.json",
    );
    d.good("--headless a.wvtsession.json --session-out b.wvtsession.json");
    let a = d.text("a.wvtsession.json");
    assert_eq!(a, d.text("b.wvtsession.json"));
    for want in [
        "\"offset_hz\": 150000",
        "\"t0_s\": 0.5",
        "\"segment_s\": [0.25, 1.75]",
        "\"analysis\": {\"open\": true, \"tab\": \"pulses\"",
        "\"threshold_db\": 9.5",
        "\"smooth\": 4",
        "\"spectrum\": {\"nfft\": 8192",
    ] {
        assert!(a.contains(want), "no {want} in {a}");
    }
    d.refused("--headless rec.sigmf-meta", "needs --screenshot or --session-out");
}

/// Each tab of the Analysis window draws its result. It needs a graphics driver: without one the
/// test says so, or fails with WVT_NEED_GPU=1.
#[cfg(feature = "window")]
#[test]
fn pictures() {
    let d = Dir::new();
    let meta = pulses(&d);
    let line = format!("--headless --geometry 640x480 {meta}");
    let (code, _, said) = d.run(&format!("{line} --screenshot shot.ppm"));
    if code != 0 && std::env::var_os("WVT_NEED_GPU").is_none() {
        return eprintln!("skipped: {said}");
    }
    assert_eq!(code, 0, "{said}");
    let header = b"P6\n640 480\n255\n";
    assert_eq!(d.size("shot.ppm"), header.len() as u64 + 640 * 480 * 3);
    let plain = fs::read(d.at("shot.ppm")).unwrap();
    assert!(plain.starts_with(header));
    let mut seen = vec![plain];
    for kind in KINDS.into_iter().chain(["raster"]) {
        let options = if kind == "raster" { "demod --analyze-opt cursors=1,bits=raster" } else { kind };
        d.good(&format!("{line} --view 0:0.002 --analyze {options} --screenshot {kind}.ppm"));
        let picture = fs::read(d.at(&format!("{kind}.ppm"))).unwrap();
        assert!(!seen.contains(&picture), "{kind} is the picture of another tab");
        seen.push(picture);
    }
}
