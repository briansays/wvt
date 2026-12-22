//! The checks of tools/config_check.cpp. The texts of --show-config and --write-config for
//! many files are compared with the C++ program in tests/against_cpp.rs.
use super::*;

fn parse(text: &str) -> (Config, Vec<String>) {
    Config::parse(text.as_bytes(), "t.conf")
}
#[track_caller]
fn clean(text: &str) -> Config {
    let (c, w) = parse(text);
    assert_eq!(w, [""; 0]);
    c
}
/// One warning contains all of the parts.
#[track_caller]
fn warned(warnings: &[String], parts: &[&str]) {
    assert!(warnings.iter().any(|w| parts.iter().all(|p| w.contains(p))), "no {parts:?} in {warnings:#?}");
}

const EXAMPLE: &str = r#"# wvt configuration file
recording.folder  = ~/wvt/recordings/
recording.name    = wvt                  # file names: <name>_<date>_<time>_<fc>_<rate>
recording.max_seconds = 0
fft.size          = 1024
# display.db_min  = auto
live.avg          = auto
gpu               = auto
ui.geometry       = 1600x950
sdr.default = b205
sdr.0.type          = b205
sdr.0.fc            = 100e6
sdr.0.rate          = 61.44e6
sdr.0.gain_db       = 0
sdr.0.agc           = off
sdr.0.port          = TX/RX              # USRP antenna: TX/RX | RX2
sdr.0.bandwidth     = auto
sdr.0.ref           = internal
sdr.1.type          = x310
sdr.1.serial        = 31F4A2C
sdr.1.args          = "addr=192.168.40.2"
sdr.1.channel       = 1
sdr.1.fc            = 2.45e9
sdr.2.type          = bb60
sdr.2.ref_level_dbm = -20
sdr.2.atten         = auto
sdr.2.amp           = auto
sdr.2.bandwidth     = 27e6
sdr.2.ext_ref       = off
sdr.3.type          = x4
sdr.3.serial        = 8N2Y
sdr.4.type            = rtlsdr
sdr.4.agc             = on
sdr.4.direct_sampling = q
sdr.4.bias_tee        = off
sdr.4.ppm             = 0
"#;

#[test]
fn example_file() {
    let c = clean(EXAMPLE);
    assert_eq!((c.recording_folder.as_bstr(), c.recording_name.as_bstr()), ("~/wvt/recordings/".into(), "wvt".into()));
    assert_eq!((c.sdr_default.as_bstr(), c.sdrs.len()), ("b205".into(), 5));
    assert_eq!(c.origin["sdr.0.rate"], "t.conf:13");
    let [b, x, bb, k, r] = &c.sdrs[..] else { unreachable!() };
    assert_eq!((b.fc, b.rate, b.gain_db, b.agc), (Some(100e6), Some(61.44e6), Some(0.0), Some(false)));
    assert_eq!((b.port.clone(), b.bandwidth, b.reference), (Some("TX/RX".into()), Some(0.0), Some("internal")));
    assert_eq!((b.channel, b.ppm), (None, None));
    assert_eq!((x.serial.as_bstr(), x.args.as_bstr()), ("31F4A2C".into(), "addr=192.168.40.2".into()));
    assert_eq!((x.channel, x.fc), (Some(1), Some(2.45e9)));
    assert_eq!((bb.ref_level_dbm, bb.atten, bb.amp, bb.ext_ref), (Some(-20.0), Some(-1), Some(-1), Some(false)));
    assert_eq!((k.kind.as_str(), k.serial.as_bstr()), ("x4", "8N2Y".into()));
    assert_eq!((r.direct_sampling, r.agc, r.bias_tee, r.ppm), (Some(2), Some(true), Some(false), Some(0)));
}

#[test]
fn lines_and_comments() {
    let c = clean("  # comment\n\n   \t\nfft.size = 2048 # trailing\nsdr.0.type = x4\nsdr.0.args = skiq#0\r\n");
    assert_eq!((c.fft_size, c.sdrs[0].args.as_bstr()), (2048, "skiq#0".into()));
    let c = clean("FFT.Size = 512\nsdr.0.type = X4\n");
    assert_eq!((c.fft_size, c.sdrs[0].kind.as_str()), (512, "x4"));
    let (c, w) = parse("fft.size = \nrecording.name = \"a \\\"b\\\"\"\nsiggen.name = \"open\nfoo\n= 3\n");
    assert_eq!(c.recording_name, "a \"b\"");
    warned(&w, &["t.conf:1:", "fft.size"]);
    warned(&w, &["t.conf:3:", "quote is not closed"]);
    warned(&w, &["t.conf:4:", "expected key = value"]);
    warned(&w, &["t.conf:5:", "without a key"]);
    let (c, w) = parse("recording.name = \"x\" y\n");
    warned(&w, &["after the closing quote"]);
    assert_eq!(c.recording_name, "wvt");
}

#[test]
fn numbers() {
    for (s, v) in [("61.44e6", 61.44e6), ("-20", -20.0), (" 2.4E6 ", 2.4e6)] {
        assert_eq!(parse_number(s.as_bytes()), Ok(v), "{s}");
    }
    for (s, hint) in [("61.44M", "use 61.44e6"), ("915 MHz", "use 915e6"), ("10m", "use 10e-3")] {
        assert!(parse_number(s.as_bytes()).unwrap_err().contains(hint), "{s}");
    }
    for s in ["abc", "0x10", "inf", "nan", ""] {
        assert!(parse_number(s.as_bytes()).is_err(), "{s}");
    }
    let (c, w) = parse("sdr.0.type = b205\nsdr.0.rate = 61.44M\nfft.overlap_pct = 99\nlive.rows_per_sec = 0.5\n");
    warned(&w, &["t.conf:2:", "sdr.0.rate", "use 61.44e6"]);
    warned(&w, &["t.conf:3:", "0 to 95"]);
    warned(&w, &["t.conf:4:", "1 to 100"]);
    assert_eq!((c.sdrs[0].rate, c.fft_overlap_pct), (None, 50.0));
}

#[test]
fn values() {
    let c = clean("recording.format = blue\nsiggen.format = BLUE\nblue.type = 2000\nblue.frame_size = 4096\n");
    assert_eq!((c.recording_container, c.siggen_container), (FileContainer::Blue, FileContainer::Blue));
    assert_eq!(c.blue, Blue { framed: true, frame: 4096 });
    let (c, w) = parse("blue.type = 3000\nblue.frame_size = 0\n");
    warned(&w, &["t.conf:1:", "1000, 2000"]);
    warned(&w, &["t.conf:2:"]);
    assert_eq!(c.blue, Config::default().blue);

    let (c, w) = parse(
        "fft.size = 1000\nlive.fft_size = 4096\nlive.avg = 0\nlive.avg = 16\nfft.window = hann\n\
         recording.sample = cf32\nrecording.format = raw\nsiggen.sample = ci8\ngpu = maybe\nui.geometry = 800x600\n\
         ui.geometry = 800\ntx.allow = 902e6:928e6, 2.4e9:2.5e9\ntx.max_gain_db = 30\nrecording.name = a/b\n\
         display.db_min = auto\ndisplay.db_max = -10\nrecording.folder = rel/dir\n",
    );
    warned(&w, &["t.conf:1:", "power of two"]);
    warned(&w, &["t.conf:3:", "live.avg"]);
    warned(&w, &["t.conf:9:", "auto, on, off"]);
    warned(&w, &["t.conf:11:", "WxH"]);
    warned(&w, &["t.conf:14:", "without '/'"]);
    warned(&w, &["t.conf:17:", "not an absolute folder"]);
    assert_eq!((c.fft_size, c.live_fft_size, c.live_avg), (1024, 4096, Some(16)));
    assert_eq!((c.fft_window, c.recording_cf32), (WindowType::Hann, true));
    assert_eq!((c.recording_container, c.siggen_sample), (FileContainer::Raw, SampleFormat::Ci8));
    assert_eq!((c.gpu, c.ui_size), (GpuMode::Auto, (800, 600)));
    assert_eq!((c.tx_allow, c.tx_max_gain_db), (vec![(902e6, 928e6), (2.4e9, 2.5e9)], Some(30.0)));
    assert_eq!((c.db_min, c.db_max), (None, Some(-10.0)));
    assert_eq!(c.recording_folder, "~/wvt-recordings/");

    let (c, w) = parse(
        "display.db_min = -10\ndisplay.db_max = -20\ntx.allow = 928e6:902e6\nsdr.0.type=b205\nsdr.0.agc = maybe\n",
    );
    warned(&w, &["t.conf:2:", "not below"]);
    warned(&w, &["t.conf:3:", "LO:HI"]);
    warned(&w, &["t.conf:5:", "on or off"]);
    assert_eq!((c.db_min, c.db_max, c.tx_allow.len()), (None, None, 0));
}

#[test]
fn network_stream() {
    let d = Config::default();
    assert_eq!((d.zmq_address.as_str(), d.zmq_ttl, d.zmq_format.as_str(), d.publish_format.as_str()), ("", 1, "", ""));
    for a in ["192.168.1.20:5601", "en0;239.10.0.1", "sdr-host.local:5601", "udp://192.168.1.20"] {
        assert_eq!(clean(&format!("zmq.address = \"{a}\"\nzmq.ttl = 4\n")).zmq_address, a);
    }
    let (c, w) = parse("zmq.address = \"a b:5600\"\nzmq.ttl = 0\nzmq.address = 10.0.0.1:99999\n");
    warned(&w, &["t.conf:1:", "stream address"]);
    warned(&w, &["t.conf:2:", "1 to 255"]);
    warned(&w, &["t.conf:3:", "stream address"]);
    assert_eq!((c.zmq_address.as_str(), c.zmq_ttl), ("", 1));

    let mut devices = [device("sim", "", "Simulator", "sim", ""), device("zmq", "1.2.3.4:5600", "ZMQ", "zmq", "")];
    d.apply_zmq_address(&mut devices);
    assert_eq!(devices[1].args, "1.2.3.4:5600");
    clean("zmq.address = 192.168.1.20:5601").apply_zmq_address(&mut devices);
    assert_eq!((devices[1].args.as_str(), devices[0].args.as_str()), ("192.168.1.20:5601", ""));
    assert_eq!(devices[1].label, "ZMQ stream (192.168.1.20:5601)");
}

#[test]
fn keys_and_profiles() {
    let (c, w) = parse(
        "fft.sise = 2048\nsdr.0.rat = 1e6\nsdr.0.type = b205\nfoo.bar = 1\nsdr.0.type = x310\nsdr.100.type = b205\n",
    );
    warned(&w, &["t.conf:1:", "unknown key 'fft.sise'", "did you mean 'fft.size'"]);
    warned(&w, &["t.conf:2:", "did you mean 'sdr.0.rate'"]);
    assert!(w.iter().any(|w| w.contains("foo.bar") && !w.contains("did you mean")));
    warned(&w, &["t.conf:5:", "replaces line 3"]);
    warned(&w, &["t.conf:6:", "unknown key 'sdr.100.type'"]);
    assert_eq!(c.sdrs[0].kind, "x310");

    let (c, w) = parse(
        "sdr.5.type = rtlsdr\nsdr.2.type = b205\nsdr.2.ppm = 3\nsdr.2.direct_sampling = q\nsdr.7.fc = 1e9\n\
         sdr.3.type = hackrf\nsdr.default = 9\n",
    );
    assert_eq!(c.sdrs.iter().map(|p| p.index).collect::<Vec<_>>(), [2, 5, 7]);
    warned(&w, &["t.conf:3:", "sdr.2.ppm does not apply to a b205"]);
    warned(&w, &["t.conf:4:", "sdr.2.direct_sampling does not apply"]);
    warned(&w, &["t.conf:5:", "sdr.7 has no sdr.7.type"]);
    warned(&w, &["t.conf:6:", "unknown type 'hackrf'", "b205"]);
    warned(&w, &["t.conf:7:", "no profile sdr.9"]);
    let lines: Vec<u32> = w.iter().map(|w| w.split(':').nth(1).unwrap().parse().unwrap()).collect();
    assert!(lines.is_sorted(), "{w:#?}");
    warned(&parse("sdr.default = x9\n").1, &["not a profile index or an SDR type"]);
    clean("sdr.default = bb60\n"); // a type without a profile
    let drivers = [b"B205".as_slice(), b"x4", b"bb60", b"hackrf"].map(sdr_driver);
    assert_eq!(drivers, [Some("uhd"), Some("skiq"), Some("bb"), None]);
}

#[test]
fn files() {
    assert!(Config::load("/nonexistent/wvt.conf".into()).is_err());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.conf");
    std::fs::write(&path, "fft.size = 4096\nbad line\n").unwrap();
    let (c, w) = Config::load(crate::cli::bytes(path.as_os_str()).as_ref()).unwrap();
    assert_eq!((c.fft_size, w.len()), (4096, 1));
    assert!(w[0].starts_with("a.conf:2:"), "{w:?}");
}

#[test]
fn file_options() {
    let line = "wvt --config /x.conf file.iq --no-config --config=/y.conf --config-dir /d1 --config-dir=/d2";
    let mut args: Vec<OsString> = line.split(' ').map(Into::into).collect();
    let f = FileArgs::take(&mut args).unwrap();
    assert_eq!(args, ["wvt", "file.iq"]);
    assert_eq!((f.file, f.dir, f.none), (Some("/y.conf".into()), Some("/d2".into()), true));
    for bad in ["--config", "--config-dir"] {
        assert!(FileArgs::take(&mut vec!["wvt".into(), bad.into()]).unwrap_err().contains(bad));
    }
}

#[test]
fn config_folder() {
    let t = tempfile::tempdir().unwrap();
    let root = os::to_path(&os::canonical(&crate::cli::bytes(t.path().as_os_str()))).to_path_buf();
    for d in ["portable/config", "repo/build", "repo/config", "bare"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    let at = |d: &str| crate::cli::bytes(d.split('/').fold(root.clone(), |p, d| p.join(d)).as_os_str());
    let find = |option: Option<BString>, program: &str| {
        Dir::find(option.as_ref().map(|o| o.as_ref()), Some(at(program).as_ref())).map(|d| (d.path, d.why))
    };
    assert!(find(Some(at("missing")), "portable").is_err());
    assert_eq!(find(Some(at("bare")), "portable"), Ok((at("bare"), "--config-dir")));
    assert_eq!(find(None, "portable"), Ok((at("portable/config"), "next to the program")));
    assert_eq!(find(None, "repo/build"), Ok((at("repo/config"), "above the program")));
}

fn device(driver: &str, args: &str, label: &str, product: &str, serial: &str) -> DeviceInfo {
    let [driver, args, label, product, serial] = [driver, args, label, product, serial].map(String::from);
    DeviceInfo { driver, args, label, product, serial }
}

#[test]
fn matching_devices() {
    let b205 = device("uhd", "serial=31DDAD7", "", "B205mini", "31DDAD7");
    let x310 = device("uhd", "addr=192.168.40.2", "", "X310", "31F4A2C");
    let other = device("uhd", "addr=192.168.40.3", "", "X310", "31F4A2D");
    let x4 = device("skiq", "8N2Y", "", "X4", "8N2Y");
    let x40 = device("skiq", "9A1B", "", "X40", "9A1B");
    let m2 = device("skiq", "#1", "", "M.2-2280", "");
    let bb = device("bb", "12345", "", "BB60C", "12345");
    let none = device("uhd", "", "USRP (none detected)", "", "");
    let sim = device("sim", "", "", "sim", "");
    for (kind, d) in [
        ("b205", &b205),
        ("usrp", &b205),
        ("x4", &x4),
        ("sidekiq", &x40),
        ("m2-2280", &m2),
        ("bb60", &bb),
        ("sim", &sim),
    ] {
        assert!(type_fits(kind.as_bytes(), d), "{kind}");
    }
    for (kind, d) in [("b210", &b205), ("x4", &b205), ("x4", &x40), ("m2", &m2), ("usrp", &none), ("b205", &none)] {
        assert!(!type_fits(kind.as_bytes(), d), "{kind}");
    }

    let c = clean(EXAMPLE);
    let index = |c: &Config, d: &DeviceInfo| c.profile_for(d).map(|p| p.index);
    assert_eq!([&b205, &x310, &other, &x4].map(|d| index(&c, d)), [Some(0), Some(1), None, Some(3)]);
    let by_card = clean("sdr.0.type = x4\nsdr.0.args = \"#0\"   # quoted: not a comment\n");
    let card = device("skiq", "#0", "", "X4", "");
    assert_eq!(index(&by_card, &card), Some(0));
    assert_eq!(index(&by_card, &x4), None);
    assert_eq!(index(&clean("sdr.4.type = usrp\nsdr.4.serial = 31ddad7\n"), &b205), Some(4));

    let list = [none.clone(), x310.clone(), b205.clone(), bb.clone(), sim];
    let default = |text: &str| parse(text).0.default_device(&list).map(|d| d.product.clone());
    assert_eq!(default(EXAMPLE).as_deref(), Some("B205mini"));
    assert_eq!(default("sdr.default = bb60\n").as_deref(), Some("BB60C"));
    assert_eq!(default(&format!("{EXAMPLE}sdr.default = 1\n")).as_deref(), Some("X310"));
    assert_eq!((default("sdr.default = x4\n"), default("")), (None, None));

    for args in ["", "serial=31DDAD7", "31ddad7"] {
        assert!(same_device(&b205, "uhd", args), "{args}");
    }
    assert!(same_device(&x310, "uhd", "addr=192.168.40.2") && !same_device(&x310, "uhd", "addr=192.168.40.9"));
    assert!(!same_device(&none, "uhd", "") && !same_device(&bb, "uhd", ""));
}

#[test]
fn profile_settings() {
    let c = clean(EXAMPLE);
    let mut s = StreamConfig { driver: "uhd".into(), ..Default::default() };
    c.sdrs[0].apply(&mut s, &["rate", "gain", "agc"]);
    assert_eq!((s.fc, s.rate, s.gain), (100e6, 2.4e6, 30.0));
    c.sdrs[0].apply(&mut s, &[]);
    assert_eq!((s.rate, s.gain, s.agc), (61.44e6, 0.0, false));
    let (c, w) = parse("sdr.0.type = bb60\nsdr.0.ref_level_dbm = -30\nsdr.0.agc = on\n");
    let mut s = StreamConfig { driver: "bb".into(), ..Default::default() };
    c.sdrs[0].apply(&mut s, &[]);
    assert_eq!((s.gain, s.agc), (-30.0, false));
    warned(&w, &["sdr.0.agc does not apply"]);
}

#[test]
fn written_and_read_back() {
    let quotes = "sdr.0.type = x4\nsdr.0.args = \"#0\"\nrecording.name = \" a\\\"b\"\n";
    for text in ["", EXAMPLE, quotes] {
        let c = clean(text);
        let written = c.file_text().to_string();
        let back = clean(&written);
        assert_eq!(back.file_text(), written.as_str());
        assert_eq!(back.sdrs.len(), c.sdrs.len());
        assert_eq!(back.recording_name, c.recording_name);
    }
    let text = Config::default().file_text().to_string();
    for want in ["\nfft.size            = 1024", "# display.db_min    = auto", "# sdr.0.type        = b205"] {
        assert!(text.contains(want), "{want}");
    }
    let show = clean(EXAMPLE).show_text(&BTreeMap::from([("gpu", "$WVT_GPU".into())])).to_string();
    for want in ["t.conf:5", "$WVT_GPU", "(auto)", "sdr.3.serial"] {
        assert!(show.contains(want), "{want}");
    }
}
