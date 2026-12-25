//! A live engine that publishes, and one that receives the stream.
mod util;
use std::sync::Arc;
use util::*;
use wvt_common::json;
use wvt_io::format::SampleFormat;
use wvt_io::recorder::{OutputName, RecordConfig};
use wvt_live::device::{self, StreamConfig};
use wvt_live::live::LiveEngine;
use wvt_live::publish::PublishConfig;
use wvt_net::wire::default_address;

fn sim() -> StreamConfig {
    StreamConfig { rate: 1e6, ..Default::default() }
}
fn zmq(args: &str) -> StreamConfig {
    StreamConfig { driver: "zmq".into(), args: args.into(), ..Default::default() }
}
fn error_has(e: &LiveEngine, what: &str) -> bool {
    e.stats().and_then(|s| s.error).is_some_and(|e| e.contains(what))
}

/// Follows a retune and a gain change of the source, with a recording.
fn follow(src: &mut LiveEngine, sub: &mut LiveEngine) {
    let st = sub.stats().unwrap();
    assert_eq!((st.rate, st.fc, st.fmt, st.notes), (1e6, 100e6, SampleFormat::Ci16, None));
    assert!(wait_for(2.5, || sub.stats().unwrap().description.to_string().contains("wvt simulator")));

    let dir = tempfile::tempdir().unwrap();
    let prefix = dir.path().join("rec").to_str().unwrap().into();
    sub.start_recording(RecordConfig { name: OutputName::Prefix(prefix), ..Default::default() }, None).unwrap();
    sleep_ms(300);
    src.set_center_freq(101e6).unwrap();
    assert!(wait_for(2.0, || sub.stats().unwrap().fc == 101e6));
    let e = sub.set_center_freq(102e6).unwrap_err();
    assert!(e.contains("source sets"), "{e}");
    src.set_gain(false, 40.0).unwrap();
    assert!(wait_for(2.0, || sub.stats().unwrap().gain == 40.0));
    sleep_ms(300);
    sub.stop_recording();
    let r = sub.recorder().status();
    assert!(r.samples > 500_000 && r.dropped == 0 && r.gaps == 0, "{r:?}");
    let meta = json::parse(&std::fs::read(r.meta_path.to_string()).unwrap()).unwrap();
    let captures = meta.get("captures").unwrap().as_array().unwrap();
    let fc: Vec<_> = captures.iter().map(|c| c.number("core:frequency", 0.0)).collect();
    assert_eq!(fc, [100e6, 101e6]);

    let st = sub.stats().unwrap();
    let sent = src.publisher().status().samples;
    assert_eq!((st.dropped, st.gap_events), (0, 0));
    assert!(st.received > 300_000 && (sent - 100_000..=sent).contains(&st.received), "{} of {sent}", st.received);
    let rows = sub.take_rows();
    assert!(rows.spans.len() > 5 && rows.cols == 2048 && rows.lin.len() == rows.spans.len() * rows.cols);
}

#[test]
fn on_tcp() {
    let (mut src, mut sub, mut sub2) = (LiveEngine::default(), LiveEngine::default(), LiveEngine::default());
    src.start(&sim()).unwrap();
    src.start_publishing(config("127.0.0.1:0")).unwrap();
    let addr = src.publisher().status().address;
    sub.start(&zmq(&addr)).unwrap();
    follow(&mut src, &mut sub);

    let subscribers = |e: &LiveEngine| e.publisher().status().subscribers.len();
    sub2.start(&zmq(&addr)).unwrap();
    assert!(wait_for(2.5, || subscribers(&src) == 2));
    let received = |e: &LiveEngine| e.stats().unwrap().received;
    let (a, b) = (received(&sub), received(&sub2));
    assert!(wait_for(2.0, || received(&sub) > a + 200_000 && received(&sub2) > b + 200_000));
    assert_eq!((sub.stats().unwrap().gap_events, sub2.stats().unwrap().gap_events), (0, 0));
    sub2.stop();
    assert!(wait_for(2.5, || subscribers(&src) == 1));

    // The end message stops the subscriber.
    src.stop_publishing();
    assert!(wait_for(2.0, || error_has(&sub, "stopped publishing")));
    sub.stop();

    // A restart of the source publishes again, with a new stream ID.
    src.start_publishing(config(&addr)).unwrap();
    let id = src.publisher().status().stream_id;
    src.start(&StreamConfig { rate: 2e6, ..sim() }).unwrap();
    assert!(src.publisher().active() && src.publisher().status().stream_id != id);
    sub.start(&zmq(&addr)).unwrap();
    assert_eq!(sub.stats().unwrap().rate, 2e6);
    sub.stop();
    src.stop();

    let e = sub.start(&zmq(&addr)).unwrap_err();
    assert!(e.contains("cannot connect"), "{e}");
    let e = sub.start(&zmq("*:5600")).unwrap_err();
    assert!(e.contains("no host"), "{e}");
}

#[test]
fn a_lost_tcp_connection_comes_back() {
    let (mut src, mut sub) = (LiveEngine::default(), LiveEngine::default());
    src.start(&sim()).unwrap();
    // A relay that can cut the connection, since the end message of a publisher stops the subscriber
    src.start_publishing(config("127.0.0.1:0")).unwrap();
    let to = src.publisher().status().address;
    let relay = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = relay.local_addr().unwrap().to_string();
    let (cut, cut_rx) = std::sync::mpsc::channel::<()>();
    let t = std::thread::spawn(move || {
        for _ in 0..2 {
            let (a, _) = relay.accept().unwrap();
            let b = std::net::TcpStream::connect(&to).unwrap();
            let (mut from, mut into) = (b.try_clone().unwrap(), a.try_clone().unwrap());
            let copy = std::thread::spawn(move || drop(std::io::copy(&mut from, &mut into)));
            let _ = cut_rx.recv();
            let _ = a.shutdown(std::net::Shutdown::Both);
            let _ = b.shutdown(std::net::Shutdown::Both);
            copy.join().unwrap();
        }
    });
    sub.start(&zmq(&addr)).unwrap();
    assert!(wait_for(2.0, || sub.stats().unwrap().received > 100_000));
    cut.send(()).unwrap();
    assert!(wait_for(2.0, || sub.stats().unwrap().gap_events == 1), "the samples of the pause are a gap");
    let st = sub.stats().unwrap();
    assert!(st.dropped > 0 && st.error.is_none() && st.notes.is_none(), "{st:?}");
    sub.stop();
    drop(cut);
    t.join().unwrap();
}

#[cfg(feature = "zmq")]
#[test]
fn on_udp() {
    use wvt_common::sample_ring::SampleRing;
    use wvt_live::publish::Publisher;
    let (mut src, mut sub) = (LiveEngine::default(), LiveEngine::default());
    src.start(&sim()).unwrap();
    let port = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let addr = format!("udp://127.0.0.1:{port}");
    src.start_publishing(config(&addr)).unwrap();
    sub.start(&zmq(&addr)).unwrap();
    follow(&mut src, &mut sub);
    let e = LiveEngine::default().start(&zmq(&addr)).unwrap_err();
    assert!(e.contains("in use"), "{e}");

    // Another source with another rate, to the same address
    let ring = Arc::new(SampleRing::new(1 << 16, 4));
    let mut other = Publisher::default();
    let fast = wvt_live::publish::PublishSource { rate: 2e6, ..source() };
    other.start(ring.clone(), fast, config(&addr)).unwrap();
    for i in 0..20 {
        push(&ring, i * 2000, 2000);
        sleep_ms(5);
    }
    assert!(wait_for(2.0, || error_has(&sub, "another rate")));
    other.stop();
    sub.stop();

    sub.start(&zmq(&addr)).unwrap();
    src.stop_publishing();
    assert!(wait_for(2.0, || error_has(&sub, "stopped publishing")));
    sub.stop();

    // Multicast, where the computer has a route for it
    let group = format!("239.10.0.1:{port}");
    let started = src.start_publishing(config(&group)).and_then(|()| sub.start(&zmq(&group)));
    match started {
        Ok(()) => assert!(wait_for(2.0, || sub.stats().unwrap().received > 100_000)),
        Err(e) => eprintln!("multicast skipped: {e}"),
    }
    sub.stop();
    src.stop();

    let e = sub.start(&zmq("udp://192.0.2.1:5600")).unwrap_err();
    assert!(e.contains("not an address of this computer"), "{e}");
    let e = sub.start(&zmq("udp://localhost:5600")).unwrap_err();
    assert!(e.contains("not an IPv4"), "{e}");
    let t = std::time::Instant::now();
    let e = sub.start(&zmq(&addr)).unwrap_err();
    assert!(e.contains("no stream"), "{e}");
    assert!((2.5..4.0).contains(&t.elapsed().as_secs_f64()));
}

#[test]
fn devices() {
    assert!(device::drivers().contains(&"zmq"));
    let list = device::enumerate(Some("zmq"));
    assert!(list.len() == 1 && list[0].args == default_address().to_string());
    let open = |driver: &str, rate| device::open(&StreamConfig { driver: driver.into(), rate, ..sim() }).err().unwrap();
    assert_eq!(open("sim", 21e6), "simulator sample rate is limited to 20 MS/s");
    assert_eq!(open("sim", f64::NAN), "sample rate must be positive");
    if !device::drivers().contains(&"uhd") {
        assert!(open("uhd", 1e6).contains("built without uhd support"));
    }
    assert!(open("x", 1e6).contains("unknown device driver 'x'"));
    // Not published without a device
    let cfg: PublishConfig = config("127.0.0.1:0");
    assert_eq!(LiveEngine::default().start_publishing(cfg).unwrap_err(), "no device is streaming");
}

#[test]
fn settings_while_it_streams() {
    use wvt_live::live::LiveParams;
    let woken = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let count = woken.clone();
    let p = LiveParams { nfft: 1024, ..Default::default() };
    let mut live = LiveEngine::new(p, move || {
        count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    });
    assert!(live.caps().is_none() && live.gain_range().is_none() && live.take_density().is_none());
    live.start(&sim()).unwrap();
    assert!(live.gain_range().is_some());
    let mut rows = live.take_rows();
    assert!(wait_for(5.0, || {
        rows = live.take_rows();
        !rows.spans.is_empty()
    }));
    assert_eq!(rows.cols, 1024);
    let gen = rows.gen;
    assert!(live.take_density().is_none(), "not asked for");

    // The scroll speed keeps the history, another FFT size does not.
    let p = LiveParams { rows_per_sec: 50.0, density: true, ..p };
    live.set_params(p);
    assert_eq!(live.take_rows().gen, gen);
    let mut image = None;
    assert!(wait_for(5.0, || {
        image = live.take_density().or(image.take());
        image.as_ref().is_some_and(|d| d.ffts > 200.0)
    }));
    let d = image.unwrap();
    assert_eq!((d.gen, d.cols), (gen, 1024));
    let column: f32 = (0..d.levels).map(|k| d.frac[k * d.cols + 300]).sum();
    assert!((column - 1.0).abs() < 1e-3, "{column}");

    live.set_params(LiveParams { nfft: 4096, max_cols: 512, density: false, ..p });
    assert!(wait_for(5.0, || {
        rows = live.take_rows();
        !rows.spans.is_empty()
    }));
    assert!(rows.gen > gen && rows.cols == 512 && rows.lin.len() == 512 * rows.spans.len());
    live.set_center_freq(101e6).unwrap();
    assert!(live.fresh_from() > 0 && live.take_density().is_none());
    // A slow computer makes fewer rows, each of more samples.
    assert!(wait_for(5.0, || woken.load(std::sync::atomic::Ordering::Relaxed) > 5));
}
