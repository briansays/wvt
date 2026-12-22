//! The TCP transport: the self-checks of `tools/stream_check.cpp`.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::thread;
use std::time::{Duration, Instant};

use wvt_io::format::SampleFormat;
use wvt_net::tcp::*;
use wvt_net::wire::{self, pack_header, pack_info, Header, Info, Kind};

const MS: Duration = Duration::from_millis(1);

fn header() -> Header {
    Header { fmt: SampleFormat::Ci16, stream_id: 0x1234, rate: 1e6, fc: 100e6, ..Default::default() }
}
fn info() -> Vec<u8> {
    pack_info(&header(), &Info { driver: "sim".into(), description: "check".into() })
}
/// `n` ci16 samples from `index` on; each sample is its index.
fn data(index: u64, n: usize) -> Vec<u8> {
    let mut m = pack_header(&Header { index, count: n as u32, ..header() }).to_vec();
    m.extend((index..index + n as u64).flat_map(|i| (i as u16 as u32 | u32::from(!i as u16) << 16).to_le_bytes()));
    m
}
fn frame(m: &[u8]) -> Vec<u8> {
    [&(m.len() as u32).to_le_bytes(), m].concat()
}

#[test]
fn hello() {
    assert_eq!(HELLO, *b"WVTS\x01\0\0\0");
    check_hello(&HELLO).unwrap();
    assert!(check_hello(b"XVTS\x01\0\0\0").unwrap_err().contains("not a wvt stream"));
    assert!(check_hello(b"WVTS\x09\0\0\0").unwrap_err().contains("version 9"));
    assert_eq!((max_samples(SampleFormat::Ci16), max_samples(SampleFormat::Cf32)), (65536, 32768));
}

#[test]
fn frames() {
    let mut messages: Vec<Vec<u8>> = (0..5).map(|k| data(k * 100, 1 + k as usize * 37)).collect();
    messages.push(info());
    let bytes = [&HELLO[..], &messages.iter().flat_map(|m| frame(m)).collect::<Vec<_>>()].concat();
    for piece in [1, 3, 7, 64, bytes.len()] {
        let mut r = FrameReader::default();
        let mut got = Vec::new();
        for p in bytes.chunks(piece) {
            r.feed(p);
            while let Some(m) = r.next_message().unwrap() {
                got.push(m.to_vec());
            }
        }
        assert_eq!(got, messages, "pieces of {piece} bytes");
    }
    let too_long = (MAX_MESSAGE as u32 + 1).to_le_bytes();
    for (bytes, want) in [
        ([&HELLO[..], &[0; 4]].concat(), "a frame of 0"),
        ([&HELLO[..], &too_long].concat(), "a frame of 262209 bytes"),
        (b"GET / HTTP/1.1\r\n\r\n".to_vec(), "not a wvt stream"),
    ] {
        let mut r = FrameReader::default();
        r.feed(&bytes);
        assert!(r.next_message().unwrap_err().contains(want));
    }
}

#[test]
fn endpoints() {
    for (s, listen, want) in [
        ("192.168.1.5:5601", false, "192.168.1.5:5601"),
        ("192.168.1.5", false, "192.168.1.5:5600"),
        ("sdr-host.local:7000", false, "sdr-host.local:7000"),
        ("[::1]:5602", false, "[::1]:5602"),
        ("[fe80::1%en0]", false, "[fe80::1%en0]:5600"),
        ("  10.0.0.1:1 ", false, "10.0.0.1:1"),
        ("*:5600", true, "*:5600"),
        (":5603", true, "*:5603"),
        ("", true, "*:5600"),
        ("*:0", true, "*:0"),
        ("0.0.0.0:5600", true, "0.0.0.0:5600"),
    ] {
        assert_eq!(Endpoint::parse(s, listen).unwrap().to_string(), want);
    }
    for s in [
        "*:5600",
        "",
        "host:0",
        "host:65536",
        "host:abc",
        "host:",
        "::1",
        "[::1",
        "[]:5600",
        "[::1]x",
        "eth0;239.1.1.1",
        "a b:5600",
        "10.0.0.300",
        "10.0.1:5600",
        "1.2.3.4.5",
    ] {
        assert!(Endpoint::parse(s, false).is_err(), "'{s}'");
    }
}

fn poll_until(s: &Server, seconds: u64, ok: impl Fn() -> bool) -> bool {
    let until = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < until {
        if ok() {
            return true;
        }
        s.poll(5 * MS, &info);
    }
    ok()
}
/// Reads messages until `quit` or the end of the connection; checks that the data
/// follows on. Gives the samples, and why the connection ended.
fn read_all(mut c: Client, quit: &AtomicBool, samples: &AtomicUsize) -> Option<String> {
    let mut m = Vec::new();
    let mut expected = None;
    while !quit.load(Relaxed) {
        match c.receive(&mut m, 50 * MS) {
            Err(e) => return Some(e),
            Ok(false) => continue,
            Ok(true) => {}
        }
        let p = wire::parse(&m).unwrap();
        assert_eq!(p.h.kind == Kind::Info, expected.is_none(), "the first message is the info message");
        if p.h.kind == Kind::Data {
            assert_eq!(expected.filter(|e| *e > 0).unwrap_or(p.h.index), p.h.index, "no gap");
            assert!(m == data(p.h.index, p.h.count as usize));
        }
        expected = Some(p.h.index + u64::from(p.h.count));
        samples.fetch_add(p.h.count as usize, Relaxed);
    }
    None
}

#[test]
fn server_and_subscribers() {
    let at = Endpoint::parse("127.0.0.1:0", true).unwrap();
    let srv = Server::listen(&at).unwrap();
    srv.set_queue_limit(2 << 20);
    let to = Endpoint { port: srv.port(), ..at.clone() };
    let e = Server::listen(&to).err().unwrap();
    assert_eq!(e, format!("port {} is in use (another publisher?)", srv.port()));

    // It does not read, and connects first.
    let mut stalled = Client::connect(&to, 2000 * MS).unwrap();
    assert!(poll_until(&srv, 2, || srv.client_count() == 1));
    let peer = srv.clients()[0].peer.clone();
    let quit = AtomicBool::new(false);
    let samples = [const { AtomicUsize::new(0) }; 2];
    thread::scope(|s| {
        for n in &samples {
            let c = Client::connect(&to, 2000 * MS).unwrap();
            let quit = &quit;
            s.spawn(move || read_all(c, quit, n));
        }
        assert!(poll_until(&srv, 2, || srv.client_count() == 3));

        // 128 MB: more than the queue limit and the socket buffers of the first one.
        let n = max_samples(SampleFormat::Ci16);
        for k in 0..512 {
            srv.broadcast(&data((k * n) as u64, n), n);
            srv.poll(Duration::ZERO, &info);
            // Wait for the readers, not for the one that does not read.
            poll_until(&srv, 5, || srv.clients().iter().all(|c| c.peer == peer || c.queued_bytes <= 1 << 20));
        }
        assert!(poll_until(&srv, 10, || samples.iter().all(|s| s.load(Relaxed) == 512 * n)));
        for c in srv.clients() {
            if c.peer != peer {
                assert_eq!(c.dropped_messages, 0);
                continue;
            }
            assert!(c.dropped_messages > 0 && c.dropped_samples == c.dropped_messages * n as i64);
            assert!(c.queued_bytes <= (2 << 20) + MAX_MESSAGE + 4);
        }
        // It reads now: whole messages that follow on.
        let mut m = Vec::new();
        let mut got = 0;
        while got < 4 {
            assert!(stalled.receive(&mut m, 1000 * MS).unwrap());
            let p = wire::parse(&m).unwrap();
            if p.h.kind == Kind::Data {
                assert_eq!(p.h.index, (got * n) as u64);
                got += 1;
            }
        }
        drop(stalled);
        assert!(poll_until(&srv, 3, || srv.client_count() == 2));
        quit.store(true, Relaxed);
    });
    drop(srv);
    // Windows tries for 2 seconds before it says that the port is closed.
    let e = Client::connect(&to, 5000 * MS).err().unwrap();
    assert!(e.refused && e.text.starts_with(&format!("cannot connect to {to}: ")), "{e:?}");
}

#[test]
fn a_server_that_closes() {
    let at = Endpoint::parse("127.0.0.1:0", true).unwrap();
    let srv = Server::listen(&at).unwrap();
    let c = Client::connect(&Endpoint { port: srv.port(), ..at }, 2000 * MS).unwrap();
    let reader = thread::spawn(move || read_all(c, &AtomicBool::new(false), &AtomicUsize::new(0)));
    assert!(poll_until(&srv, 2, || srv.client_count() == 1));
    srv.flush(200 * MS, &info);
    drop(srv);
    assert_eq!(reader.join().unwrap().unwrap(), "the publisher closed the connection");
}

#[test]
fn no_wait_reads_what_has_arrived() {
    let at = Endpoint::parse("127.0.0.1:0", true).unwrap();
    let srv = Server::listen(&at).unwrap();
    let mut c = Client::connect(&Endpoint { port: srv.port(), ..at }, 2000 * MS).unwrap();
    assert!(poll_until(&srv, 2, || srv.client_count() == 1));
    let mut m = Vec::new();
    while c.receive(&mut m, 100 * MS).unwrap() {} // the info message
    let sent = data(0, 10);
    srv.broadcast(&sent, 10);
    srv.poll(Duration::ZERO, &info);
    thread::sleep(200 * MS);
    assert_eq!(c.receive(&mut m, Duration::ZERO), Ok(true));
    assert_eq!(m, sent);
    assert_eq!(c.receive(&mut m, Duration::ZERO), Ok(false));
}
