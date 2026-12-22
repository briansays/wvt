//! Protobuf message formats: the self-checks of `tools/zmq_check.cpp`. The messages in
//! hex are from protoc.
use wvt_io::format::SampleFormat;
use wvt_net::format::*;
use wvt_net::wire::Header;

mod util;
use util::*;

/// iq { seq: 7 fc_hz: 915e6 rate_hz: 2.4e6 gain_db: -12.5 time_ns: 1793750400123456789
/// samples: [0.5, -0.25, 1, 0] } of config/protobuf_iq.proto
const IQ: &str =
    "123408071100000060e544cb411900000000804f424125000048c12915cd12377caee41832100000003f000080be0000803f00000000";
/// kind: 3 i: [100, -200, 32767] q: [-32768, 0, 1] rate: 1e6 index: 123456789012
/// meta { name: "rx1" fc_khz: 433920 }
const FLAT: &str = "08031207c8018f03feff031a05ffff030002210000000080842e412894b4e4f4cb0332090a037278311080be1a";
const FLAT_FORMAT: &str = "[format]\nencoding = protobuf\n[socket]\ntype = pull\n[protobuf]\n\
    match.kind = uint32 1 == 3\nmatch.name = string 6.1 == \"rx1\"\n\
    i = sint32 2\nq = sint32 3\nrate = double 4\nindex = int64 5\nfc = uint32 6.2 * 1e3\n";

fn proto(keys: &str) -> String {
    format!("[format]\nencoding = protobuf\n[socket]\ntype = sub\n[protobuf]\n{keys}")
}

#[test]
fn the_example() {
    let f = example("protobuf_iq");
    assert_eq!(f.summary(), "sub, tcp connect 127.0.0.1:5558, protobuf, float samples in field 2.6");
    let iq = hex(IQ);
    let g = decode(&f, &iq).unwrap();
    let want = Header {
        fmt: SampleFormat::Cf32,
        count: 2,
        fc: 915e6,
        rate: 2.4e6,
        gain: -12.5,
        time_ns: 1793750400123456789,
        ..Default::default()
    };
    assert_eq!((g.h, g.seq, g.has_index, g.in_place), (want, Some(7), false, true));
    assert_eq!(to_f32(&g.samples), [0.5, -0.25, 1.0, 0.0]);
    assert_eq!(decode(&f, &hex("0a040a026869")).unwrap_err(), "match.iq does not match");
    let g = decode(&f, &hex("1209190000000080842e41")).unwrap();
    assert_eq!((g.h.count, g.h.rate, g.h.fc, g.seq), (0, 1e6, 0.0, Some(0)), "proto3 leaves zeros out");
    decode_error(&f, &hex("12020801"), "no rate in the message");
    for n in 1..iq.len() {
        assert!(!decode(&f, &iq[..n]).unwrap_err().is_empty());
    }
    let mut out = Vec::new();
    f.encode(&want, 7, SampleFormat::Cf32, &cf32(&[0.5, -0.25, 1.0, 0.0]), &mut out).unwrap();
    assert_eq!(out, iq, "the same bytes as protoc");
}

#[test]
fn i_and_q_arrays() {
    let f = format(FLAT_FORMAT);
    let m = hex(FLAT);
    let g = decode(&f, &m).unwrap();
    assert_eq!((g.h.fmt, g.h.count, g.h.rate, g.h.fc), (SampleFormat::Ci16, 3, 1e6, 433.92e6));
    assert_eq!((g.has_index, g.h.index, g.in_place), (true, 123456789012, false));
    let values = [100, -32768, -200, 0, 32767, 1];
    assert_eq!(to_i16(&g.samples), values);
    let mut out = Vec::new();
    f.encode(&g.h, 0, SampleFormat::Ci16, &ci16(&values), &mut out).unwrap();
    assert_eq!(out, m, "the same bytes as protoc");

    let mut other = m.clone();
    other[1] = 4;
    assert_eq!(decode(&f, &other).unwrap_err(), "match.kind does not match");
    decode_error(&format(&format!("{FLAT_FORMAT}[samples]\nformat = ci8\n")), &m, "does not fit in ci8");
    let g = decode(&format(&format!("{FLAT_FORMAT}[samples]\nformat = ci32\n")), &m).unwrap();
    assert_eq!((g.h.fmt, to_f32(&g.samples)[1]), (SampleFormat::Cf32, -32768.0 / 2147483648.0));
}

#[test]
fn bytes_and_unpacked_samples() {
    let f = format(&proto("samples = bytes 1\nrate = float 2 * 1e6\n[samples]\nformat = ci16\nendian = big\n"));
    let g = decode(&f, &hex("0a0801020304050607081500002040")).unwrap();
    assert_eq!((g.h.rate, to_i16(&g.samples)), (2.5e6, vec![0x0102, 0x0304, 0x0506, 0x0708]));
    decode_error(&f, &hex("0a030102031500002040"), "not whole samples");

    // proto2: iq: [1, -2, 300, -128] rate: 48000 seq: -1; negative values take 10 bytes.
    let m = hex("080108feffffffffffffffff0108ac020880ffffffffffffffff0111000000000070e7401801");
    let f = format(&proto("samples = unpacked int32 1\nrate = double 2\n"));
    let g = decode(&f, &m).unwrap();
    assert_eq!((g.h.rate, to_i16(&g.samples)), (48000.0, vec![1, -2, 300, -128]));
    let mut out = Vec::new();
    f.encode(&g.h, 0, SampleFormat::Ci16, &g.samples, &mut out).unwrap();
    assert_eq!(out, m[..m.len() - 2], "without seq");
    let f = format(&proto("samples = int32 1\nrate = double 2\nseq = sint64 3\n"));
    assert_eq!(decode(&f, &m).unwrap_err(), "negative message counter");
    let f = format(&proto("samples = int32 1\nrate = float 2\n"));
    decode_error(&f, &m, "wire type i64, not i32");
    let f = format(&proto("samples = float 1\n[stream]\nrate = 1e6\n"));
    decode_error(&f, &hex("0a0c0000803f0000803f0000803f"), "not I and Q pairs");
    decode_error(&f, &hex("0a03000000"), "not whole float");
}

#[test]
fn every_element_type() {
    let values: Vec<i16> = (0..16).map(|k| k * 1000 - 8000).collect();
    for ty in [
        "float",
        "double",
        "sint32",
        "int32",
        "sfixed32",
        "int64",
        "packed sint64",
        "unpacked float",
        "unpacked sint32",
        "bytes",
    ] {
        let bytes = if ty == "bytes" { "[samples]\nformat = ci16\norder = qi\n" } else { "" };
        let f = format(&proto(&format!(
            "match.v = uint32 1 == 2\nseq = uint32 3\nfc = double 4.1\nrate = double 4.2\nsamples = {ty} 5\n{bytes}"
        )));
        let h = Header { fc: 100e6, rate: 1e6, ..Default::default() };
        let mut out = Vec::new();
        f.encode(&h, 41, SampleFormat::Ci16, &ci16(&values), &mut out).unwrap();
        let g = decode(&f, &out).unwrap();
        assert_eq!((g.h.count, g.seq, g.h.fc), (8, Some(41), 100e6), "{ty}");
        let got = match g.h.fmt {
            SampleFormat::Ci16 => to_i16(&g.samples),
            _ => to_f32(&g.samples).iter().map(|v| (v * 32768.0).round() as i16).collect(),
        };
        assert_eq!(got, values, "{ty}");
        // The largest message fits in the limit.
        let n = f.publish_max_samples();
        f.encode(&h, u64::MAX, SampleFormat::Ci16, &ci16(&vec![-32768; 2 * n]), &mut out).unwrap();
        assert!(n > 1000 && out.len() <= f.publish_max_bytes() && out.len() <= 256 << 10, "{ty}");
        assert_eq!(decode(&f, &out).unwrap().h.count, n as u32);
    }
}

#[test]
fn bad_files() {
    for (keys, want) in [
        ("samples = float 1\nrate = double 2\n[header]\nbytes = 4\n", "[header] is for encoding = binary"),
        ("rate = double 2\n", "the samples are missing"),
        ("samples = float 1\n", "the sample rate is missing"),
        ("samples = float8 1\n", "unknown type 'float8'"),
        ("samples = float 0\n", "bad field number '0'"),
        ("samples = float 1..2\n", "bad field number ''"),
        ("samples = float 2.1\nrate = double 2\n", "is inside rate (field 2), which is not a sub-message"),
        ("samples = float 1\nrate = double 1\n", "are both field 1"),
        ("samples = uint32 1\nrate = double 2\n", "has no negative values"),
        ("samples = bytes 1\nrate = double 2\n", "[samples] format is missing"),
        ("samples = packed bytes 1\nrate = double 2\n", "packed and unpacked are for number arrays"),
        ("i = float 1\nq = double 2\nrate = double 3\n", "i and q must have the same type"),
        ("samples = float 1\nrate = double 2\nseq = double 3\n", "must be an integer type"),
        ("samples = float 1\nrate = double 2\nmatch.x = uint32 3 == -1\n", "-1 does not fit in uint32"),
        ("samples = float 1\nrate = double 2\nmatch.x = uint32 3\n", "write TYPE FIELD == VALUE"),
        ("samples = float iq.samples\nrate = double 3\n", "'iq' is a name"),
        ("samples = 2.6\nrate = double 3\n", "can be left out with proto = FILE"),
        ("message = Flat\ni = i\nq = q\nrate = rate\n", "message needs proto = FILE"),
    ] {
        format_error(&proto(keys), want);
    }
    let binary =
        "[socket]\ntype = sub\n[protobuf]\nsamples = float 1\n[samples]\nformat = cf32\n[stream]\nrate = 1e6\n";
    format_error(binary, "only with encoding = protobuf");
    format_error("[format]\nencoding = json\n", "is not binary or protobuf");
    let e = parse(
        proto("samples = float 1\nrate = double 2\ncount = uint32 3\n[samples]\nendian = big\n").as_bytes(),
        b"test.ini",
    );
    assert!(e.format.is_ok() && e.warnings.len() == 2, "{e:?}");
}

const FLAT_PROTO: &str = "syntax = \"proto3\";
enum Kind { KIND_UNKNOWN = 0; DATA = 3; STATUS = 4; }
message Meta { string name = 1; uint32 fc_khz = 2; }
message Flat {
  Kind kind = 1; repeated sint32 i = 2; repeated sint32 q = 3; double rate = 4; int64 index = 5;
  Meta meta = 6; map<string, int32> tags = 7; float level = 8;
  repeated float old_iq = 9 [packed = false];
}
message Other { int32 x = 1; }
";

#[test]
fn names_from_a_proto_file() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("flat.proto"), FLAT_PROTO).unwrap();
    std::fs::write(dir.path().join("broken.proto"), "syntax = \"proto3\";\nmessage A { int32 x = }\n").unwrap();
    let ini = wvt_common::os::from_path(&dir.path().join("zmq_t.ini"));
    let load = |keys: &str| {
        let e = parse(proto(keys).as_bytes(), &ini);
        assert_eq!(e.warnings, [""; 0]);
        e.format
    };
    let layout = |keys: &str| match load(keys).unwrap().encoding {
        Encoding::Protobuf(l) => l,
        e => panic!("{e:?}"),
    };

    // The example with names gives the same layout as with numbers.
    let Encoding::Protobuf(by_number) = example("protobuf_iq").encoding else { panic!() };
    let by_name = layout(&format!(
        "proto = {EXAMPLES}/protobuf_iq.proto\nmessage = Envelope\nmatch.iq = present iq\nseq = iq.seq\nfc = iq.fc_hz\n\
         rate = iq.rate_hz\ngain = float iq.gain_db\ntime_ns = iq.time_ns\nsamples = iq.samples\n"
    ));
    let plain = |f: &Option<ProtoField>| f.clone().map(|f| ProtoField { name: String::new(), ..f });
    let all = |l: &ProtoLayout| [&l.seq, &l.fc, &l.rate, &l.gain, &l.time_ns].map(plain);
    assert_eq!(all(&by_name), all(&by_number));
    assert_eq!(by_name.matches, by_number.matches);
    assert_eq!(by_name.schema.as_ref().unwrap().message, "wvt.example.Envelope");
    match (by_name.samples, by_number.samples) {
        (Samples::Interleaved(a), Samples::Interleaved(b)) => {
            assert_eq!((a.name.as_str(), a.path, a.ty, a.packed), ("iq.samples", b.path, b.ty, b.packed));
        }
        x => panic!("{x:?}"),
    }

    const HEAD: &str = "proto = flat.proto\nmessage = Flat\n";
    let f = load(&format!(
        "{HEAD}match.kind = kind == DATA\nmatch.name = meta.name == \"rx1\"\ni = i\nq = q\nrate = rate\nindex = index\n\
         fc = meta.fc_khz * 1e3\n"
    ))
    .unwrap();
    let m = hex(FLAT);
    let g = decode(&f, &m).unwrap();
    assert_eq!((g.h.count, g.h.fc, g.h.index, to_i16(&g.samples)[1]), (3, 433.92e6, 123456789012, -32768));
    let mut status = m;
    status[1] = 4;
    assert_eq!(decode(&f, &status).unwrap_err(), "match.kind does not match");
    let packed = |keys: &str| match layout(&format!("{HEAD}{keys}[stream]\nrate = 1e6\n")).samples {
        Samples::Interleaved(f) | Samples::Split { i: f, .. } => f.packed,
    };
    assert!(packed("i = i\nq = q\n") && !packed("samples = old_iq\n") && packed("samples = packed old_iq\n"));
    load(&format!("{HEAD}i = 2\nq = sint32 q\nrate = 4\n")).unwrap();

    for (keys, want) in [
        ("samples = sint32 2\nq = 3\nrate = rate\n", "set samples, or i and q"),
        ("samples = iq\nrate = rate\n", "Flat has no field 'iq' (kind, i, q, rate"),
        ("samples = i\nrate = rate.x\n", "rate is not a message"),
        ("samples = i\nrate = tags\n", "tags is a map"),
        ("samples = level\nrate = rate\n", "level is not repeated"),
        ("samples = i\nrate = rate\nseq = i\n", "i is repeated"),
        ("i = i\nq = q\nrate = float rate\n", "rate is double in the .proto file, not float"),
        ("i = i\nq = q\nrate = rate\nmatch.k = kind == DAT\n", "Kind has no value 'DAT'"),
        ("i = i\nq = q\nrate = rate\nmatch.m = meta == 1\n", "meta is a message"),
        ("i = meta\nq = q\nrate = rate\n", "not a message"),
    ] {
        let e = load(&format!("{HEAD}{keys}")).expect_err(want);
        assert!(e.contains(want), "'{e}' without '{want}'");
    }
    for (head, want) in [
        ("proto = flat.proto\n", "has 3 top-level messages"),
        ("proto = flat.proto\nmessage = Nope\n", "no message 'Nope' in flat.proto (Meta, Flat, Other)"),
        ("proto = missing.proto\nmessage = Flat\n", "proto: missing.proto"),
        ("proto = broken.proto\n", "broken.proto:2:"),
    ] {
        let e = load(&format!("{head}i = i\nq = q\nrate = rate\n")).expect_err(want);
        assert!(e.contains(want), "'{e}' without '{want}'");
    }
}
