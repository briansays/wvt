//! The wire format: the self-checks of `tools/zmq_check.cpp` that need no libzmq.
use wvt_io::format::SampleFormat;
use wvt_net::pb;
use wvt_net::wire::*;

mod util;
use util::hex;

fn header() -> Header {
    Header {
        kind: Kind::Data,
        fmt: SampleFormat::Ci16,
        flags: FLAG_AGC | FLAG_RETUNE,
        stream_id: 0xa1b2c3d4,
        count: 3,
        index: 0x0102030405060708,
        fc: 915.25e6,
        rate: 2.4e6,
        gain: -20.5,
        time_ns: 1793750400123456789,
    }
}
fn message(h: &Header) -> Vec<u8> {
    let mut m = pack_header(h).to_vec();
    m.resize(HEADER_BYTES + h.count as usize * h.fmt.bytes(), 0x5a);
    m
}
fn info(driver: &str, description: &str) -> Vec<u8> {
    pack_info(&header(), &Info { driver: driver.into(), description: description.into() })
}

#[test]
fn data_messages() {
    let h = header();
    let m = message(&h);
    assert_eq!(m.len(), 64 + 12);
    assert_eq!(m[..12], *b"WVTZ\x01\x01\x02\x03\xd4\xc3\xb2\xa1");
    assert_eq!((m[16], m[23]), (8, 1), "little-endian index");
    assert_eq!(m[56..64], [0; 8], "reserved");
    let r = parse(&m).unwrap();
    assert_eq!((r.h, r.samples), (h, &m[64..]));

    for (fmt, count) in [(SampleFormat::Cu8, 4000), (SampleFormat::Ci16, 2000), (SampleFormat::Cf32, 1000)] {
        assert_eq!(max_samples(fmt), count);
        let m = message(&Header { fmt, count: count as u32, ..h });
        assert_eq!((m.len(), parse(&m).unwrap().h.fmt), (64 + 8000, fmt));
    }
    assert_eq!(bytes_per_sample(SampleFormat::Cf64), None);
    assert!(parse(&message(&Header { count: 0, flags: FLAG_END, ..h })).is_ok());
    assert!(parse(&message(&Header { fc: 0.0, ..h })).is_ok());
    let mut future = m;
    future[60] = 0xee;
    future[7] |= 0x80;
    assert!(parse(&future).is_ok(), "reserved bytes and unknown flags are ignored");
}

#[test]
fn info_messages() {
    let h = header();
    let m = info("uhd", "USRP B205mini serial 31A2B3C");
    let r = parse(&m).unwrap();
    assert_eq!(r.h, Header { kind: Kind::Info, count: 0, ..h });
    assert_eq!(r.info, Info { driver: "uhd".into(), description: "USRP B205mini serial 31A2B3C".into() });
    assert_eq!(parse(&info("", "")).unwrap().info, Info::default());
    // A 3-byte character over the cut at 1000.
    let long = format!("{}\u{20ac}{}", "x".repeat(998), "x".repeat(1999));
    assert_eq!(parse(&info("sim", &long)).unwrap().info.description.len(), 998);
    assert_eq!(parse(&info("sim", "a\nb\x1b[31mc")).unwrap().info.description, "a?b?[31mc");
}

#[test]
fn bad_messages() {
    #[track_caller]
    fn bad(m: &[u8], want: &str) {
        let e = parse(m).expect_err(want);
        assert!(e.contains(want), "'{e}' without '{want}'");
    }
    let h = header();
    let good = message(&h);
    bad(&[], "too short");
    bad(&good[..63], "too short");
    for (at, value, want) in [
        (0, b'X', "not a wvt"),
        (4, 2, "version 2"),
        (5, 3, "kind"),
        (6, 0, "format"),
        (6, 9, "format"),
        (15, 0xff, "need"), // a huge count
    ] {
        let mut m = good.clone();
        m[at] = value;
        bad(&m, want);
    }
    bad(&good[..good.len() - 1], "need 12 bytes");
    bad(&[&good[..], &[0]].concat(), "need 12 bytes");
    for rate in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        bad(&message(&Header { rate, ..h }), "rate");
    }
    for fc in [-1.0, f64::NAN] {
        bad(&message(&Header { fc, ..h }), "frequency");
    }
    bad(&message(&Header { gain: f64::NAN, ..h }), "gain");

    let i = info("uhd", "B205");
    let mut m = i.clone();
    m[12] = 1;
    bad(&m, "with samples");
    bad(&[&i[..], b"!"].concat(), "extra bytes");
    bad(&i[..i.len() - 2], "cut short");
    bad(&i[..HEADER_BYTES + 1], "cut short");
    m = i;
    m[HEADER_BYTES..HEADER_BYTES + 2].fill(0xff);
    bad(&m, "too long");
}

#[test]
fn addresses() {
    let good = |s: &str| UdpAddress::parse(s).unwrap();
    for (s, text, multicast) in [
        ("127.0.0.1:5600", "127.0.0.1:5600", false),
        ("  192.168.1.20  ", "192.168.1.20:5600", false),
        ("239.10.0.1:6000", "239.10.0.1:6000", true),
        ("224.0.0.1:1", "224.0.0.1:1", true),
        ("en0;239.10.0.1:5600", "en0;239.10.0.1:5600", true),
        ("192.168.1.2;239.10.0.1:5600", "192.168.1.2;239.10.0.1:5600", true),
        ("010.001.002.003:65535", "10.1.2.3:65535", false),
    ] {
        assert_eq!((good(s).to_string().as_str(), good(s).multicast()), (text, multicast));
    }
    for (s, want) in [
        ("", "no address"),
        ("   ", "no address"),
        ("localhost:5600", "not an IPv4"),
        ("1.2.3:5600", "not an IPv4"),
        ("1.2.3.4.5:5600", "not an IPv4"),
        ("256.1.1.1:5600", "not an IPv4"),
        ("1.2.3.-4:5600", "not an IPv4"),
        ("1.2.3.4:0", "bad port"),
        ("1.2.3.4:65536", "bad port"),
        ("1.2.3.4:", "bad port"),
        ("1.2.3.4:56a", "bad port"),
        ("1.2.3.4:999999999999", "bad port"),
        ("0.0.0.0:5600", "not an address"),
        ("255.255.255.255:5600", "broadcast"),
        ("240.0.0.1:5600", "reserved"),
        ("en0;192.168.1.20:5600", "multicast group only"),
        (";239.10.0.1:5600", "interface"),
        ("e n0;239.10.0.1:5600", "interface"),
        ("[::1]:5600", "not an IPv4"),
    ] {
        let e = UdpAddress::parse(s).expect_err(s);
        assert!(e.contains(want), "'{s}': {e}");
    }
}

#[test]
fn default_addresses() {
    let up = |ip| Interface { ip, up: true, running: true, ..Default::default() };
    let lo = Interface { loopback: true, ..up([127, 0, 0, 1]) };
    let en0 = up([192, 168, 1, 20]);
    let local = up([169, 254, 10, 1]);
    let vpn = Interface { point_to_point: true, ..up([10, 8, 0, 2]) };
    let idle = Interface { running: false, ..up([172, 17, 0, 1]) };
    let down = Interface { up: false, ..en0.clone() };
    for (all, want) in [
        (vec![], [127, 0, 0, 1]),
        (vec![lo.clone()], [127, 0, 0, 1]),
        (vec![lo, en0.clone()], en0.ip),
        (vec![vpn, en0.clone()], en0.ip),
        (vec![idle, up([10, 0, 0, 5])], [10, 0, 0, 5]),
        (vec![local.clone(), en0.clone()], en0.ip),
        (vec![local], [169, 254, 10, 1]),
        (vec![en0.clone(), up([192, 168, 2, 30])], en0.ip),
        (vec![down], [127, 0, 0, 1]),
    ] {
        assert_eq!(pick_address(&all), UdpAddress { iface: "".into(), ip: want, port: 5600 }, "{all:?}");
    }
    let here = default_address();
    assert_eq!(UdpAddress::parse(&here.to_string()), Ok(here.clone()));
    assert!(!here.multicast());
}

#[test]
fn sample_index() {
    let mut t = Tracker::default();
    let mut at = |index, stream_id, count| t.next(&Header { index, stream_id, count, ..header() });
    assert_eq!(at(5000, 7, 100), Event::First);
    assert_eq!(at(5100, 7, 100), Event::InOrder);
    assert_eq!(at(5500, 7, 100), Event::Lost(300));
    assert_eq!(at(5200, 7, 100), Event::Late);
    assert_eq!(at(5500, 7, 100), Event::Late);
    assert_eq!(at(5550, 7, 100), Event::Late, "over the expected index");
    assert_eq!(at(5600, 7, 0), Event::InOrder);
    assert_eq!(at(5600, 7, 0), Event::InOrder, "a message without samples changes nothing");
    assert_eq!(at(0, 8, 100), Event::NewStream);
    assert_eq!(at(100, 8, 100), Event::InOrder);
    assert_eq!((t.stream_id(), t.expected()), (Some(8), Some(200)));
    t.reset();
    assert_eq!(t.next(&header()), Event::First);
}

#[test]
fn protobuf_wire() {
    let max = [[0xff; 9].as_slice(), &[1]].concat();
    assert_eq!(pb::take_varint(&mut &max[..]), Some(u64::MAX));
    assert_eq!(pb::take_varint(&mut &[[0xff; 10].as_slice(), &[1]].concat()[..]), None, "11 bytes");
    assert_eq!(pb::take_varint(&mut &max[..3]), None);
    for x in [0, 1, -1, 63, -64, 2147483647, -2147483648, i64::MAX, i64::MIN] {
        assert_eq!(pb::unzigzag(pb::zigzag(x)), x);
    }
    assert_eq!((pb::zigzag(-1), pb::zigzag(1)), (1, 2));
    for x in [0, 127, 128, 300, u64::MAX] {
        let mut out = Vec::new();
        pb::put_varint(&mut out, x);
        assert_eq!(out.len(), pb::varint_size(x));
        assert_eq!(pb::take_varint(&mut &out[..]), Some(x));
    }
    let read = |s: &str| {
        let m = hex(s);
        let mut r = pb::Reader(&m);
        let mut n = 0;
        while r.next_field()?.is_some() {
            n += 1;
        }
        Ok::<_, String>(n)
    };
    assert_eq!(read("0807120268691d0000803f"), Ok(3));
    assert_eq!(read("0805"), Ok(1));
    for (s, want) in
        [("0a05010203", "past the end"), ("0b", "group"), ("0001", "field number 0"), ("0d0000", "cut off")]
    {
        assert!(read(s).expect_err(s).contains(want));
    }
}
