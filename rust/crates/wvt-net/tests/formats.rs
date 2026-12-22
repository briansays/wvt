//! Message formats from files with a fixed header: the self-checks of `tools/zmq_check.cpp`.
use wvt_io::format::{decode as decode_samples, FormatParams, SampleFormat};
use wvt_net::format::*;
use wvt_net::tcp;
use wvt_net::wire::{self, Header, Info};

mod util;
use util::*;

const OK: &str = "[socket]\ntype = sub\n[samples]\nformat = cf32\n[stream]\nrate = 1e6\n";
const CI16: &str = "[socket]\ntype = sub\n[samples]\nformat = ci16\n[stream]\nrate = 1e6\n";

#[test]
fn example_files() {
    let none = scan(b"");
    assert!(none.len() == 1 && none[0].format.as_ref().is_ok_and(StreamFormat::is_builtin));
    assert!(find(&none, "WVT").is_some() && find(&none, "other").is_none());

    let list = scan(EXAMPLES.as_bytes());
    let ids: Vec<_> = list.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids, ["wvt", "example_header", "gnuradio_sub_cf32", "protobuf_iq", "raw_pull_ci16", "wvt_ci16"]);
    assert!(list.iter().all(|e| e.format.is_ok() && e.warnings.is_empty()), "{list:?}");
    let gr = example("gnuradio_sub_cf32");
    assert_eq!((gr.socket, gr.bind, gr.frame), (SocketType::Sub, false, None));
    assert_eq!((gr.address.as_str(), gr.name.as_str()), ("127.0.0.1:5555", "GNU Radio PUB Sink (cf32)"));
    let raw = example("raw_pull_ci16");
    assert_eq!((raw.socket, raw.fixed.rate, raw.fixed.fc), (SocketType::Pull, 1e6, 433.92e6));
}

#[test]
fn wvt_as_a_file() {
    let h = Header {
        count: 5,
        index: 9,
        fc: 915.25e6,
        rate: 2.4e6,
        gain: -20.5,
        time_ns: 1793750400123456789,
        ..Default::default()
    };
    let samples = ci16(&[-4000, -3000, -2000, -1000, 0, 1000, 2000, 3000, 4000, 5000]);
    let m = [&wire::pack_header(&h)[..], &samples].concat();
    let f = example("wvt_ci16");
    let a = decode(&StreamFormat::builtin(), &m).unwrap();
    assert_eq!(decode(&f, &m).unwrap(), a);
    assert!(a.in_place && a.has_index && a.samples == samples);
    let cu8 = wire::pack_header(&Header { fmt: SampleFormat::Cu8, count: 0, ..h });
    decode_error(&f, &cu8, "match.format does not match");
    decode_error(&f, &wire::pack_info(&h, &Info::default()), "match.kind does not match");
}

#[test]
fn big_endian_header() {
    let mut m = b"ABCD\x01\0\0\0".to_vec();
    m.extend(77u32.to_be_bytes());
    m.extend(2.4e9f64.to_be_bytes());
    m.extend(2400u32.to_be_bytes()); // kS/s
    m.extend(1793750400000000000u64.to_be_bytes());
    let values = [1, -2, 300, -400, 32767, -32768i16];
    m.extend(values.iter().flat_map(|v| v.to_be_bytes()));
    let f = example("example_header");
    let g = decode(&f, &m).unwrap();
    let want = Header { count: 3, fc: 2.4e9, rate: 2.4e6, time_ns: 1793750400000000000, ..Default::default() };
    assert_eq!((g.h, g.has_index, g.seq), (want, false, Some(77)));
    assert_eq!(to_i16(&g.samples), values);
    for (at, value, want) in [(0, b'X', "match.magic"), (4, 2, "match.type")] {
        let mut m = m.clone();
        m[at] = value;
        decode_error(&f, &m, want);
    }
    decode_error(&f, &m[..31], "too short");
}

#[test]
fn raw_samples() {
    let f = example("gnuradio_sub_cf32");
    let m = cf32(&[0.5, -0.5, 0.25, 1.0, 0.0, 0.0, -1.0, 0.125]);
    let g = decode(&f, &m).unwrap();
    assert!(g.in_place && g.samples == m);
    assert_eq!((g.h.count, g.h.rate, g.h.fc, g.h.fmt), (4, 2e6, 100e6, SampleFormat::Cf32));
    decode_error(&f, &m[..7], "whole samples");
    decode_error(&f, &vec![0; f.max_bytes + 8], "too large");
}

#[test]
fn sample_conversions() {
    let pull = |samples: &str| format(&format!("[socket]\ntype = pull\n[samples]\n{samples}\n[stream]\nrate = 1e6\n"));
    let g = decode(&pull("format = cu8\norder = qi"), &[1, 2, 3, 4]).unwrap();
    assert_eq!((g.h.fmt, g.samples), (SampleFormat::Cu8, vec![2, 1, 4, 3]));
    let g = decode(&pull("format = ci8"), &[64, 192]).unwrap();
    assert_eq!((g.h.fmt, to_f32(&g.samples)), (SampleFormat::Cf32, vec![0.5, -0.5]));
    let big = [0.75f64.to_be_bytes(), (-0.25f64).to_be_bytes()].concat();
    assert_eq!(to_f32(&decode(&pull("format = cf64\nendian = big"), &big).unwrap().samples), [0.75, -0.25]);

    let f = format(&format!("{CI16}[header]\nbytes = 4\ncount = u16le @ 0\nmatch.m = i16be @ 2 == -2\n"));
    let mut m = vec![2, 0, 0xff, 0xfe, 1, 0, 2, 0, 3, 0, 4, 0, 9, 9, 9, 9];
    assert_eq!(to_i16(&decode(&f, &m).unwrap().samples), [1, 2, 3, 4], "the rest is not used");
    m[0] = 4;
    decode_error(&f, &m, "count does not fit");
}

#[test]
fn bad_files() {
    let ok = |more: &str| format!("{OK}{more}");
    for (text, want) in [
        ("[samples]\nformat = cf32\n[stream]\nrate = 1e6\n".into(), "type is missing"),
        (
            "[socket]\ntype = dish\ntransport = tcp\n[samples]\nformat = cf32\n[stream]\nrate = 1e6\n".into(),
            "dish works only",
        ),
        (
            "[socket]\ntype = pull\ntransport = udp\n[samples]\nformat = cf32\n[stream]\nrate = 1e6\n".into(),
            "udp works only",
        ),
        (
            "[socket]\ntype = dish\nmode = connect\n[samples]\nformat = cf32\n[stream]\nrate = 1e6\n".into(),
            "mode = bind",
        ),
        ("[socket]\ntype = sub\n[samples]\nformat = cf32\n".into(), "rate is missing"),
        ("[socket]\ntype = sub\n[stream]\nrate = 1e6\n".into(), "format is missing"),
        (ok("[samples]\nformat = ci12\n"), ":8: format: 'ci12' is not"),
        (ok("[header]\nbytes = 8\nfc = f64le @ 4\n"), "fc (bytes 4 to 11) is outside the header"),
        (ok("[header]\nbytes = 4\nmatch.m = \"ABCDE\" @ 0\n"), "match.m is outside the header"),
        (ok("[header]\nbytes = 8\nfc = u24le @ 0\n"), "unknown type 'u24le'"),
        (ok("[header]\nbytes = 8\nindex = u64le @ 0 * 2\n"), "scale is allowed only"),
        (ok("[header]\nbytes = 8\ncount = f32le @ 0\n"), "integer type"),
        (ok("[header]\nbytes = 8\nmatch.m = u8 @ 0 == 256\n"), "256 does not fit in u8"),
        (ok("[header]\nbytes = 16\nindex = u64le @ 0\nseq = u32le @ 8\n"), "not both"),
        ("[socket]\ntype = sub\n[samples]\nformat = cf32\n[stream]\nrate = 2.4M\n".into(), "not a number"),
        ("type = sub\n".into(), "before the first [section]"),
        ("[socket]\ntype = router\n".into(), "not dish, sub or pull"),
        (ok("[header]\nfc = f64le 0\n"), "TYPE @ OFFSET"),
    ] {
        format_error(&text, want);
    }
    let e = parse(ok("[socket]\naddres = 1.2.3.4:5\n[extra]\nx = 1\n").as_bytes(), b"test.ini");
    assert!(e.format.is_ok() && e.name == "test");
    assert_eq!(e.warnings.len(), 2);
    assert!(e.warnings[0].contains("(did you mean 'address'?)") && e.warnings[1].contains("[extra]"));
    let f = format(OK);
    assert!(f.tcp() && !f.bind);
    assert_eq!(format(&ok("[format]\nname = \"A # B\"   # comment\n")).name, "A # B");
}

#[test]
fn a_folder() {
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in [
        ("zmq_bad.ini", "[socket]\ntype = dish\ntransport = tcp\n"),
        ("zmq_wvt.ini", OK),
        ("zmq_good.ini", OK),
        ("other.ini", "not a format"),
    ] {
        std::fs::write(dir.path().join(name), text).unwrap();
    }
    let dir = wvt_common::os::from_path(dir.path());
    let l = scan(&dir);
    assert_eq!(l.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["wvt", "bad", "good", "wvt"]);
    assert!(l[1].format.as_ref().unwrap_err().starts_with("zmq_bad.ini: "));
    assert!(l[2].format.is_ok());
    assert!(l[3].format.as_ref().unwrap_err().contains("'wvt' is taken"));
    assert!(resolve(&dir, "bad").unwrap_err().starts_with("ZMQ format 'bad': zmq_bad.ini"));
}

#[test]
fn by_id() {
    for id in ["", "wvt", "WVT"] {
        assert!(is_builtin_id(id) && resolve(EXAMPLES.as_bytes(), id).unwrap().is_builtin());
    }
    assert!(!is_builtin_id("wvt_ci16"));
    assert_eq!(example("gnuradio_sub_cf32").summary(), "sub, tcp connect 127.0.0.1:5555, cf32 (complex float32)");
    assert!(example("example_header").summary().contains("ci16 (complex int16) big endian"));
    assert_eq!(StreamFormat::builtin().summary(), "dish, udp bind, the wvt header");
    assert!(resolve(EXAMPLES.as_bytes(), "nope").unwrap_err().contains("no ZMQ format 'nope' (no zmq_nope.ini in "));
    assert_eq!(resolve(b"", "x").unwrap_err(), "no ZMQ format 'x' (no config folder)");
}

#[test]
fn targets() {
    #[track_caller]
    fn check(got: Result<Target, String>, want: &str) {
        match got {
            Ok(t) => {
                let kind = if matches!(t, Target::Wvt(_)) { "wvt " } else { "" };
                assert_eq!(format!("{kind}{}", t.endpoint()), want);
            }
            Err(e) => assert!(want.starts_with('!') && e.contains(&want[1..]), "{e}, not {want}"),
        }
    }
    let b = StreamFormat::builtin();
    let here = wire::default_address();
    for (typed, want) in [
        ("", format!("wvt tcp://{here}")),
        ("udp://", format!("udp://{here}")),
        ("udp://239.1.2.3:7000", "udp://239.1.2.3:7000".into()),
        ("239.1.2.3:7000", "udp://239.1.2.3:7000".into()),
        ("eth0;239.1.2.3", "udp://eth0;239.1.2.3:5600".into()),
        ("10.0.0.5:5601", "wvt tcp://10.0.0.5:5601".into()),
        ("tcp://sdr.local", "wvt tcp://sdr.local:5600".into()),
        ("*:5600", "!no host".into()),
    ] {
        check(b.subscribe_target(typed), &want);
    }
    for (typed, want) in [
        ("", "wvt tcp://*:5600"),
        ("127.0.0.1:7001", "wvt tcp://127.0.0.1:7001"),
        ("udp://127.0.0.1:7001", "udp://127.0.0.1:7001"),
        ("239.1.2.3", "udp://239.1.2.3:5600"),
    ] {
        check(b.publish_target(typed), want);
    }
    let sub = format(&format!("{OK}[socket]\naddress = 10.0.0.5:5555\n").replace("address", "address"));
    for (typed, want) in [
        ("", "tcp://10.0.0.5:5555"),
        ("tcp://host.local:6000", "tcp://host.local:6000"),
        ("udp://1.2.3.4:5", "!receives on tcp, not udp"),
        ("1.2.3.4", "!host:port"),
        ("1.2.3.4:70000", "!host:port"),
        ("*:5555", "!mode = bind"),
    ] {
        check(sub.subscribe_target(typed), want);
    }
    check(format(OK).subscribe_target(""), "!no address");
    let pull = format("[socket]\ntype = pull\nmode = bind\n[samples]\nformat = cf32\n[stream]\nrate = 1e6\n");
    check(pull.subscribe_target("*:5556"), "tcp://*:5556");

    // The publisher has the other mode.
    let mut gr = example("gnuradio_sub_cf32");
    check(gr.publish_target("*:5555"), "tcp://*:5555");
    check(gr.subscribe_target("*:5555"), "!mode = bind");
    gr.bind = true;
    check(gr.publish_target("*:5555"), "!mode = bind");
    check(gr.publish_target(""), "tcp://127.0.0.1:5555");
    assert_eq!(tcp::default_publish_address("10.0.0.5:5601"), "*:5601");
}

#[test]
fn message_counter() {
    use CounterEvent as E;
    let mut c = MessageCounter::new(8);
    assert_eq!(c.next(250), E::First);
    for s in 251..259 {
        assert_eq!(c.next(s), E::InOrder); // wraps at 256
    }
    assert_eq!(c.next(6), E::Lost(3));
    assert_eq!((c.next(6), c.next(5), c.next(7)), (E::Late, E::Late, E::InOrder));
    let mut w = MessageCounter::new(64);
    w.next(100000);
    assert_eq!(w.next(100000 - 5000), E::Restart);
    assert_eq!(w.next(95001 + 2000000), E::Restart);
    assert_eq!(w.next(95001 + 2000001), E::InOrder);
}

#[test]
fn encode_then_decode() {
    let ring: Vec<i16> = (0..8).flat_map(|k| [1000 * k, -1000 * k]).collect();
    let mut out = Vec::new();
    for id in ["gnuradio_sub_cf32", "raw_pull_ci16", "example_header", "wvt_ci16"] {
        let f = example(id);
        f.check_publish().unwrap();
        let in_message = f.rate_in_message();
        let h = Header {
            rate: if in_message { 1e6 } else { f.fixed.rate },
            fc: if in_message { 433.92e6 } else { f.fixed.fc },
            gain: 12.5,
            index: 123456789012,
            time_ns: 1700000000123456789,
            ..Default::default()
        };
        f.encode(&h, 77, SampleFormat::Ci16, &ci16(&ring), &mut out).unwrap();
        let g = decode(&f, &out).unwrap();
        assert_eq!((g.h.count, g.h.rate, g.h.fc), (8, h.rate, h.fc), "{id}");
        let values = match g.h.fmt {
            SampleFormat::Ci16 => to_i16(&g.samples),
            _ => to_f32(&g.samples).iter().map(|v| (v * 32768.0) as i16).collect(),
        };
        assert_eq!(values, ring, "{id}");
        match id {
            "example_header" => assert_eq!((g.seq, g.h.time_ns), (Some(77), h.time_ns)),
            "wvt_ci16" => {
                assert_eq!((g.h.index, g.h.time_ns, g.h.gain), (h.index, h.time_ns, h.gain));
                assert_eq!(decode(&StreamFormat::builtin(), &out).unwrap(), g);
            }
            _ => {}
        }
    }
}

#[test]
fn every_sample_layout() {
    // Exact in every format but cu8, which has no 0 (127.5 is 128), and ci8.
    let x: Vec<[f32; 2]> = (0..8).map(|k| [k as f32 / 16.0, -(k as f32) / 32.0]).collect();
    let ring = cf32(x.as_flattened());
    for (fmt, limit) in [("cu8", 0.006), ("ci8", 0.004), ("ci16", 1e-6), ("ci32", 1e-6), ("cf32", 0.0), ("cf64", 0.0)] {
        for endian in ["little", "big"] {
            for order in ["iq", "qi"] {
                let f = format(&format!(
                    "[socket]\ntype = pull\n[header]\nbytes = 4\nseq = u32be @ 0\n[samples]\nformat = {fmt}\n\
                     endian = {endian}\norder = {order}\n[stream]\nrate = 1e6\n"
                ));
                let mut out = Vec::new();
                f.encode(&Header::default(), 1, SampleFormat::Cf32, &ring, &mut out).unwrap();
                assert_eq!(out.len(), 4 + 8 * f.samples.fmt.bytes());
                let g = decode(&f, &out).unwrap();
                let mut back = [[0.0; 2]; 8];
                decode_samples(&FormatParams { fmt: g.h.fmt, ..Default::default() }, &g.samples, &mut back);
                for (a, b) in back.as_flattened().iter().zip(x.as_flattened()) {
                    assert!((a - b).abs() <= limit, "{fmt} {endian} {order}: {a}, not {b}");
                }
            }
        }
    }
}

#[test]
fn limits_of_a_message() {
    let with = |more: &str| format(&format!("{CI16}{more}"));
    let h = Header { fc: 2.4e9, rate: 1e6, ..Default::default() };
    let mut out = Vec::new();
    let mut encode = |f: &StreamFormat| f.encode(&h, 0, SampleFormat::Ci16, &[0; 4], &mut out).map(|()| out.clone());
    let e = encode(&with("[header]\nbytes = 2\nfc = u16le @ 0\n")).unwrap_err();
    assert_eq!(e, "fc 2400000000 does not fit in u16le");
    assert_eq!(encode(&with("[header]\nbytes = 2\nfc = u16le @ 0 * 1e6\n")).unwrap()[..2], 2400u16.to_le_bytes());
    assert_eq!(with("[header]\nbytes = 1\ncount = u8 @ 0\n").publish_max_samples(), 255);
    assert_eq!(with("").publish_max_samples(), (256 << 10) / 4);
    let dish = format("[socket]\ntype = dish\n[samples]\nformat = cf32\n[stream]\nrate = 1e6\n");
    assert_eq!(dish.publish_max_samples(), 8064 / 8);
    for (more, want) in [
        ("[socket]\ntopic = iq\nframes = 1\n", "frames = last or 2"),
        ("[socket]\nframes = 3\n", "frames = last or 1"),
        ("[socket]\nmax_bytes = 64\n[header]\nbytes = 63\n", "no sample fits"),
    ] {
        assert!(with(more).check_publish().unwrap_err().contains(want));
    }
    with("[socket]\ntopic = iq\nframes = 2\n").check_publish().unwrap();
}

#[test]
fn loops() {
    let [gr, pull, wvt, file] = ["gnuradio_sub_cf32", "raw_pull_ci16", "wvt", "wvt_ci16"].map(example);
    for (rx, a, tx, b, want) in [
        (&wvt, "udp://127.0.0.1:5600", &wvt, "udp://127.0.0.1:5600", true),
        (&wvt, "udp://127.0.0.1:5600", &wvt, "udp://127.0.0.1:5601", false),
        (&file, "127.0.0.1:5600", &wvt, "udp://127.0.0.1:5600", true),
        (&file, "127.0.0.1:5600", &wvt, "*:5600", false),
        (&wvt, "127.0.0.1:5600", &wvt, "*:5600", true),
        (&wvt, "localhost:5600", &wvt, "", true),
        (&wvt, "10.0.0.9:5600", &wvt, "*:5600", false),
        (&wvt, "127.0.0.1:5601", &wvt, "*:5600", false),
        (&wvt, "127.0.0.1:5600", &wvt, "udp://127.0.0.1:5600", false),
        (&gr, "127.0.0.1:5555", &gr, "*:5555", true),
        (&gr, "localhost:5555", &gr, "127.0.0.1:5555", true),
        (&gr, "127.0.0.1:5555", &pull, "127.0.0.1:5555", false),
        (&gr, "10.0.0.2:5555", &gr, "127.0.0.1:5555", false),
        (&gr, "127.0.0.1:5555", &wvt, "127.0.0.1:5555", false),
    ] {
        assert_eq!(publish_reaches_subscriber(rx, a, tx, b), want, "{} {a} from {} {b}", rx.id, tx.id);
    }
}
