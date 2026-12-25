//! With libzmq: the publisher on UDP, and both sides with format files.
#![cfg(feature = "zmq")]
mod util;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

use util::*;
use wvt_common::sample_ring::SampleRing;
use wvt_io::format::SampleFormat;
use wvt_live::device::{self, StreamConfig};
use wvt_live::publish::{PublishConfig, PublishSource, Publisher};
use wvt_live::zmq::{self, Kind, Opt, Socket};
use wvt_net::format::StreamFormat;
use wvt_net::wire::{self, Event, Header, Tracker};

fn free_tcp_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}
fn free_udp_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}
fn dish() -> (Socket, String) {
    let s = Socket::new(Kind::Dish).unwrap();
    s.set(Opt::ReceiveHwm, 100_000);
    s.set(Opt::ReceiveBuffer, 8 << 20);
    s.set(Opt::ReceiveTimeoutMs, 100);
    s.set(Opt::LingerMs, 0);
    let address = format!("127.0.0.1:{}", free_udp_port());
    s.bind(&format!("udp://{address}")).unwrap();
    s.join(wire::GROUP.as_bytes()).unwrap();
    (s, address)
}

#[test]
fn radio_to_dish() {
    assert!(zmq::has_draft());
    let (dish, address) = dish();
    let radio = Socket::new(Kind::Radio).unwrap();
    radio.set(Opt::LingerMs, 0);
    radio.connect(&format!("udp://{address}")).unwrap();
    // The largest message
    let mut sent = wire::pack_header(&Header { count: 2000, rate: 1e6, ..Default::default() }).to_vec();
    sent.extend((0..8000u32).map(|i| (i * 7 + 3) as u8));
    // UDP has no handshake: the radio drops messages until its connection is up.
    let mut got = Vec::new();
    assert!(wait_for(3.0, || {
        radio.send(&sent, Some(wire::GROUP.as_bytes()), false).unwrap();
        dish.receive(|d| got = d.to_vec()).is_some()
    }));
    assert_eq!(got, sent);
    assert_eq!(wire::parse(&got).unwrap().h.count, 2000);
}

#[test]
fn publisher_on_udp() {
    const TOTAL: i64 = 100_000;
    const HALF: i64 = TOTAL / 2;
    const TOTAL2: i64 = 200_000;
    let (dish, address) = dish();
    let receiver = std::thread::spawn(move || {
        let (mut all, mut ends) = (Vec::new(), 0);
        let until = Instant::now() + Duration::from_secs(10);
        while ends < 2 && Instant::now() < until {
            dish.receive(|d| {
                ends += usize::from(wire::parse(d).is_ok_and(|m| m.h.flags & wire::FLAG_END != 0));
                all.push(d.to_vec());
            });
        }
        all
    });

    // A normal stream at 1 MS/s, with a retune and a gain change half way
    let to = config(&format!("udp://{address}"));
    let ring = Arc::new(SampleRing::new(1 << 18, 4));
    let mut p = Publisher::default();
    p.start(ring.clone(), source(), to.clone()).unwrap();
    for at in (0..TOTAL).step_by(5000) {
        if at == HALF {
            p.retune_mark().unwrap().note(HALF, 101e6);
            p.set_gain(true, 40.0);
        }
        push(&ring, at, 5000);
        sleep_ms(2);
    }
    let id = p.status().stream_id;
    p.stop();
    let s1 = p.status();
    assert_eq!((s1.active, s1.error, s1.samples, s1.skipped), (false, None, TOTAL, 0));

    // A small ring and many samples at once: it falls behind and skips.
    let small = Arc::new(SampleRing::new(4096, 4));
    p.start(small.clone(), source(), to).unwrap();
    assert_ne!(p.status().stream_id, id);
    push(&small, 0, TOTAL2);
    p.stop();
    let s2 = p.status();
    assert_eq!(s2.samples + s2.skipped, TOTAL2);

    let (mut infos, mut got, mut lost2) = (0, [0; 2], 0);
    let mut ends = [None; 2];
    let mut start = None;
    let mut tracker = Tracker::default();
    for raw in receiver.join().unwrap() {
        let m = wire::parse(&raw).unwrap();
        let h = m.h;
        let first = h.stream_id == id;
        let which = usize::from(!first);
        if h.kind == wire::Kind::Info {
            infos += 1;
            assert_eq!((m.info, h.rate), (source().info, 1e6));
            continue;
        }
        if h.flags & wire::FLAG_END != 0 {
            ends[which] = Some(h.index);
            continue;
        }
        assert!((1..=2000).contains(&h.count) && matches_pattern(&m));
        got[which] += i64::from(h.count);
        match tracker.next(&h) {
            Event::Late => panic!("a late message"),
            Event::Lost(n) if !first => lost2 += n,
            Event::Lost(n) => panic!("{n} samples lost"),
            Event::NewStream => lost2 += h.index,
            Event::First | Event::InOrder => {}
        }
        if first {
            let after = h.index >= HALF as u64;
            assert!(after || h.index + u64::from(h.count) <= HALF as u64, "no message crosses the retune");
            assert_eq!(h.fc, if after { 101e6 } else { 100e6 });
            assert_eq!(h.flags & wire::FLAG_RETUNE != 0, h.index == HALF as u64);
            if after {
                assert!(h.gain == 40.0 && h.flags & wire::FLAG_AGC != 0);
            }
            let t0 = *start.get_or_insert(h.time_ns);
            assert!((h.time_ns - t0).abs_diff(h.index * 1000) <= 1);
        }
    }
    assert!(infos >= 2);
    assert_eq!(got, [TOTAL, s2.samples]);
    assert_eq!(ends, [Some(TOTAL as u64), Some(TOTAL2 as u64)]);
    assert_eq!(lost2, s2.skipped as u64);
}

/// Sends messages from its own thread, on a socket that binds on the loopback.
struct Sender {
    address: String,
    quit: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Sender {
    /// `make(seq)` gives the frames of a message; none: skip it.
    fn new(kind: Kind, make: impl Fn(u64) -> Vec<Vec<u8>> + Send + 'static) -> Sender {
        let s = Socket::new(kind).unwrap();
        s.set(Opt::LingerMs, 0);
        s.bind("tcp://127.0.0.1:*").unwrap();
        let address = s.last_endpoint().strip_prefix("tcp://").unwrap().to_string();
        let quit = Arc::<AtomicBool>::default();
        let q = quit.clone();
        let thread = std::thread::spawn(move || {
            for seq in 0.. {
                if q.load(Relaxed) {
                    break;
                }
                let frames = make(seq);
                for (i, f) in frames.iter().enumerate() {
                    s.send(f, None, i + 1 < frames.len()).unwrap();
                }
                sleep_ms(1);
            }
        });
        Sender { address, quit, thread: Some(thread) }
    }
}
impl Drop for Sender {
    fn drop(&mut self) {
        self.quit.store(true, Relaxed);
        self.thread.take().unwrap().join().unwrap();
    }
}
fn open(format: StreamFormat, address: &str) -> Result<Arc<dyn device::Device>, String> {
    device::open(&StreamConfig { driver: "zmq".into(), args: address.into(), format, ..Default::default() })
}
fn f32s(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect()
}
fn i16s(b: &[u8]) -> Vec<i16> {
    b.chunks_exact(2).map(|b| i16::from_le_bytes(b.try_into().unwrap())).collect()
}

#[test]
fn receives_protobuf_among_other_messages() {
    const N: u64 = 50;
    let f = example("protobuf_iq");
    let g = f.clone();
    let tx = Sender::new(Kind::Pub, move |seq| {
        if seq % 3 == 2 {
            return vec![b"\x0a\x0a\x0a\x08overload".to_vec()]; // a Status
        }
        let msg = seq - seq / 3; // the count of the IqData messages
        let h = Header { fc: 433.92e6, rate: 250e3, gain: 7.5, ..Default::default() };
        let v = (0..N).flat_map(|k| [(msg * N + k) as f32 / 65536.0, -0.5]).flat_map(f32::to_le_bytes);
        let mut out = Vec::new();
        g.encode(&h, msg, SampleFormat::Cf32, &v.collect::<Vec<_>>(), &mut out).unwrap();
        vec![out]
    });
    let d = open(f, &tx.address).unwrap();
    assert_eq!((d.sample_rate(), d.center_freq(), d.format()), (250e3, 433.92e6, SampleFormat::Cf32));
    let r = receive(&*d, |r| r.bytes.len() as u64 >= 20 * N * 8);
    let v = f32s(&r.bytes);
    assert!(v.chunks_exact(2).all(|s| s[1] == -0.5));
    assert!(v.chunks_exact(2).zip(v[2..].chunks_exact(2)).all(|(a, b)| b[0] == a[0] + 1.0 / 65536.0));
    assert!(r.gaps.is_empty());
}

#[test]
fn receives_raw_samples() {
    // The PUB Sink of GNU Radio
    let samples: Vec<f32> = (0..64).flat_map(|k| [0.01 * k as f32, -0.01 * k as f32]).collect();
    let bytes: Vec<u8> = samples.iter().flat_map(|v| v.to_le_bytes()).collect();
    let tx = Sender::new(Kind::Pub, move |_| vec![bytes.clone()]);
    let d = open(example("gnuradio_sub_cf32"), &tx.address).unwrap();
    assert_eq!((d.sample_rate(), d.center_freq(), d.format()), (2e6, 100e6, SampleFormat::Cf32));
    assert!(d.description().to_string().contains("GNU Radio PUB Sink"), "{}", d.description());
    let r = receive(&*d, |r| r.bytes.len() >= 10 * 64 * 8);
    assert!(f32s(&r.bytes).starts_with(&samples));
    assert!(r.gaps.is_empty());

    // PUSH and PULL lose nothing.
    let samples: Vec<i16> = (0..32).flat_map(|k| [k, -k]).collect();
    let bytes: Vec<u8> = samples.iter().flat_map(|v| v.to_le_bytes()).collect();
    let tx = Sender::new(Kind::Push, move |_| vec![bytes.clone()]);
    let d = open(example("raw_pull_ci16"), &tx.address).unwrap();
    assert_eq!((d.sample_rate(), d.format()), (1e6, SampleFormat::Ci16));
    let r = receive(&*d, |r| r.bytes.len() >= 10 * 32 * 4);
    assert!(i16s(&r.bytes).chunks_exact(64).all(|c| c == samples));
}

#[test]
fn the_counter_and_the_index_show_losses() {
    // Two frames, a message counter with gaps, big-endian samples
    let tx = Sender::new(Kind::Pub, |seq| {
        if seq % 10 == 5 {
            return vec![];
        }
        let mut m = b"ABCD\x01\0\0\0".to_vec();
        m.extend((seq as u32).to_be_bytes());
        m.extend(2.4e9f64.to_be_bytes());
        m.extend(500u32.to_be_bytes()); // kS/s
        m.resize(32, 0);
        m.extend((1..=6i16).flat_map(i16::to_be_bytes));
        vec![b"iq".to_vec(), m]
    });
    let d = open(example("example_header"), &tx.address).unwrap();
    assert_eq!((d.sample_rate(), d.center_freq()), (5e5, 2.4e9));
    let r = receive(&*d, |r| r.gaps.len() >= 3);
    assert!(r.gaps.iter().all(|g| *g == (Some(3), "network loss".into())), "{:?}", r.gaps);
    assert_eq!(i16s(&r.bytes)[..6], [1, 2, 3, 4, 5, 6]);

    // A sample index, then a new rate
    let f = parsed(
        "[socket]\ntype = sub\n[header]\nbytes = 16\nindex = u64le @ 0\nrate = f64le @ 8\n[samples]\nformat = ci16\n",
    );
    let new_rate = Arc::<AtomicBool>::default();
    let n = new_rate.clone();
    let tx = Sender::new(Kind::Pub, move |seq| {
        if seq % 7 == 3 {
            return vec![]; // 4 samples
        }
        let rate = if n.load(Relaxed) { 2e6f64 } else { 1e6 };
        vec![[&(seq * 4).to_le_bytes()[..], &rate.to_le_bytes(), &[0; 16]].concat()]
    });
    let d = open(f.clone(), &tx.address).unwrap();
    let r = receive(&*d, |r| r.gaps.len() >= 3);
    // The first gap can have the messages from before the start too.
    assert!(r.gaps.iter().all(|g| g.0 == Some(4)), "{:?}", r.gaps);
    new_rate.store(true, Relaxed);
    let d = {
        drop(d);
        new_rate.store(false, Relaxed);
        open(f, &tx.address).unwrap()
    };
    new_rate.store(true, Relaxed);
    receive(&*d, |_| d.fatal_error().is_some());
    assert!(d.fatal_error().unwrap().contains("another rate"));
}

#[test]
fn open_errors() {
    let tx = Sender::new(Kind::Pub, |_| vec![b"hello".to_vec()]);
    let e = open(example("example_header"), &tx.address).err().unwrap();
    assert!(e.contains("none is of the format"), "{e}");
    let free = format!("127.0.0.1:{}", free_tcp_port());
    let e = open(example("raw_pull_ci16"), &free).err().unwrap();
    assert!(e.contains(&format!("no message from tcp://{free}")), "{e}");
    let e = open(example("gnuradio_sub_cf32"), "localhost").err().unwrap();
    assert!(e.contains("host:port"), "{e}");
}

/// The publisher sends the pattern with a format; the device receives it with the same.
fn round_trip(format: StreamFormat, to: &str, from: &str, rate: f64, fc: f64, lossless: bool) {
    let id = format.name.clone();
    let ring = Arc::new(SampleRing::new(1 << 18, 4));
    let mut p = Publisher::default();
    let src = PublishSource { rate, gain: 20.0, ..source() };
    p.start(ring.clone(), src, PublishConfig { address: to.into(), ttl: 1, format: format.clone() }).unwrap();
    let quit = AtomicBool::new(false);
    std::thread::scope(|s| {
        // The device waits for the first message.
        s.spawn(|| {
            for at in (0..).step_by(1000) {
                if quit.load(Relaxed) {
                    break;
                }
                push(&ring, at, 1000);
                sleep_ms(1);
            }
        });
        let run = || {
            let d = open(format, from)?;
            assert_eq!((d.sample_rate(), d.center_freq()), (rate, fc), "{id}");
            Ok::<_, String>((receive(&*d, |r| r.bytes.len() >= 40_000 * 8), d.format()))
        };
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
        quit.store(true, Relaxed);
        let (r, fmt) = got.unwrap().unwrap();
        let v: Vec<i64> = match fmt {
            SampleFormat::Ci16 => i16s(&r.bytes).into_iter().map(i64::from).collect(),
            _ => f32s(&r.bytes).into_iter().map(|v| (v * 32768.0).round() as i64).collect(),
        };
        let index: Vec<i64> = v.chunks_exact(2).map(|s| s[0] | s[1] << 15).collect();
        assert!(index.windows(2).all(|w| w[1] > w[0]), "{id}: in order");
        let lost = index[index.len() - 1] - index[0] + 1 - index.len() as i64;
        let gaps: i64 = r.gaps.iter().map(|g| g.0.unwrap()).sum();
        assert_eq!(lost, if lossless { 0 } else { gaps }, "{id}: lost samples");
    });
    let s = p.status();
    assert!(s.active && s.error.is_none() && s.messages > 0, "{id}: {s:?}");
}

#[test]
fn both_sides_with_format_files() {
    let tcp = || format!("127.0.0.1:{}", free_tcp_port());
    let a = tcp();
    round_trip(example("gnuradio_sub_cf32"), &a, &a, 2e6, 100e6, true);
    let a = tcp();
    round_trip(example("raw_pull_ci16"), &a, &a, 1e6, 433.92e6, true);
    let a = tcp();
    round_trip(example("example_header"), &a.replace("127.0.0.1", "*"), &a, 1e6, 100e6, true);
    let a = tcp();
    round_trip(example("protobuf_iq"), &a, &a, 1e6, 100e6, true);
    let topic = "[socket]\ntype = sub\ntopic = iq\n[header]\nbytes = 8\nindex = u64le @ 0\n[samples]\nformat = ci16\n\
                 [stream]\nrate = 1e6\nfc = 100e6\n";
    let a = tcp();
    round_trip(parsed(topic), &a, &a, 1e6, 100e6, true);
    let split = "[format]\nencoding = protobuf\n[socket]\ntype = pull\n[protobuf]\nindex = uint64 1\nfc = double 2\n\
                 rate = uint32 3 * 1e3\ni = sint32 4.1\nq = sint32 4.2\n";
    let a = tcp();
    round_trip(parsed(split), &a, &a, 1e6, 100e6, true);
}

#[test]
fn both_sides_on_udp() {
    let udp = || format!("127.0.0.1:{}", free_udp_port());
    let a = udp();
    round_trip(example("wvt_ci16"), &a, &a, 1e6, 100e6, false);
    let text = "[format]\nencoding = protobuf\n[socket]\ntype = dish\n[protobuf]\nseq = uint32 1\n\
                samples = unpacked int32 2\n[stream]\nrate = 1e6\nfc = 100e6\n";
    let a = udp();
    round_trip(parsed(text), &a, &a, 1e6, 100e6, false);
}

#[test]
fn a_second_pub_on_the_port() {
    let ring = Arc::new(SampleRing::new(4096, 4));
    let format = example("gnuradio_sub_cf32");
    let cfg = PublishConfig { address: format!("127.0.0.1:{}", free_tcp_port()), ttl: 1, format };
    let (mut a, mut b) = (Publisher::default(), Publisher::default());
    a.start(ring.clone(), source(), cfg.clone()).unwrap();
    let e = b.start(ring, source(), cfg).unwrap_err();
    assert!(e.contains("is in use"), "{e}");
}
