//! Format files, and the messages that they decode. A message that decodes is encoded
//! again and decoded a second time: the count and the samples stay the same.
#![no_main]
use std::sync::LazyLock;

use libfuzzer_sys::fuzz_target;
use wvt_io::format::SampleFormat;
use wvt_net::format::{parse, Encoding, StreamFormat};

static FIXED: LazyLock<Vec<StreamFormat>> = LazyLock::new(|| {
    let binary = [
        "[socket]\ntype = sub\n[header]\nbytes = 32\nmatch.magic = \"AB\" @ 0\nmatch.t = u8 @ 2 == 1\nseq = u32be @ 4\n\
         fc = f64be @ 8\nrate = u32be @ 16 * 1e3\ntime_ns = u64be @ 20\ngain = i16le @ 28 * 0.5\n[samples]\n\
         format = ci16\nendian = big\n",
        "[socket]\ntype = pull\n[header]\nbytes = 2\ncount = u16le @ 0\n[samples]\nformat = cu8\norder = qi\n[stream]\n\
         rate = 1e6\n",
        "[socket]\ntype = sub\n[header]\nbytes = 8\nindex = u64le @ 0\n[samples]\nformat = cf64\nendian = big\n[stream]\n\
         rate = 1e6\n",
        "[socket]\ntype = sub\n[samples]\nformat = ci8\n[stream]\nrate = 1e6\n",
        "[socket]\ntype = sub\n[samples]\nformat = cf32\n[stream]\nrate = 1e6\n",
    ];
    let protobuf = [
        "match.iq = present 2\nseq = uint64 2.1\nfc = double 2.2\nrate = double 2.3\ngain = float 2.4\n\
         time_ns = fixed64 2.5\nsamples = float 2.6\n",
        "match.kind = uint32 1 == 3\nmatch.name = string 6.1 == \"rx1\"\ni = sint32 2\nq = sint32 3\nrate = double 4\n\
         index = int64 5\nfc = uint32 6.2 * 1e3\n",
        "samples = bytes 1\nrate = float 2 * 1e6\n[samples]\nformat = ci16\nendian = big\norder = qi\n",
        "samples = unpacked int32 1\nseq = sint64 3\n[samples]\nformat = cu8\n[stream]\nrate = 1e6\n",
        "i = double 1.1.1\nq = double 1.1.2\n[stream]\nrate = 1e6\n",
    ];
    let head = "[format]\nencoding = protobuf\n[socket]\ntype = sub\n[protobuf]\n";
    let all = binary.map(String::from).into_iter().chain(protobuf.map(|k| format!("{head}{k}")));
    all.map(|t| parse(t.as_bytes(), b"fixed.ini").format.unwrap()).collect()
});

fn decode_with(f: &StreamFormat, data: &[u8]) {
    let (mut scratch, mut scratch2, mut out) = (Vec::new(), Vec::new(), Vec::new());
    let d = match f.decode(data, &mut scratch) {
        Ok(d) => d,
        Err(e) => return assert!(!e.is_empty()),
    };
    let h = d.message.h;
    assert_eq!(d.message.samples.len(), h.count as usize * h.fmt.bytes());
    assert_eq!(Some(h.fmt), f.ring_format());
    assert!(h.rate > 0.0 && h.rate <= 1e10 && (0.0..=1e12).contains(&h.fc));

    if f.check_publish().is_err() {
        return;
    }
    let n = f.publish_max_samples().min(h.count as usize);
    let ring = &d.message.samples[..n * h.fmt.bytes()];
    if f.encode(&h, d.seq.unwrap_or(0), h.fmt, ring, &mut out).is_err() {
        return; // a value that does not fit after the scale (rounding)
    }
    if let Encoding::Binary(l) = &f.encoding {
        assert_eq!(out.len(), l.bytes + n * f.samples.fmt.bytes());
    }
    assert!(n < f.publish_max_samples() || out.len() <= f.publish_max_bytes());
    // A match that overlaps a field can change the field, so this may fail.
    let Ok(again) = f.decode(&out, &mut scratch2) else { return };
    assert_eq!(again.message.h.count as usize, n);
    let nan = h.fmt == SampleFormat::Cf32
        && ring.chunks_exact(4).any(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]).is_nan());
    assert!(nan || again.message.h.fmt != h.fmt || again.message.samples == ring);
}

fuzz_target!(|data: &[u8]| {
    FIXED.iter().for_each(|f| decode_with(f, data));
    let e = parse(data, b"fuzz.ini");
    match e.format {
        Err(e) => assert!(!e.is_empty()),
        Ok(f) => {
            assert!(f.rate_in_message() || f.fixed.rate > 0.0);
            decode_with(&f, data);
        }
    }
});
