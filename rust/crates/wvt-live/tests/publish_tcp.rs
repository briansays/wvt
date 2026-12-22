//! The built-in format on TCP: one publisher, three subscribers that connect at different
//! times. No libzmq.
mod util;
use std::sync::Arc;
use std::time::Duration;

use util::*;
use wvt_common::sample_ring::SampleRing;
use wvt_live::publish::Publisher;
use wvt_net::tcp::{Client, Endpoint};
use wvt_net::wire::{self, Kind};

struct Subscriber {
    c: Client,
    info_first: bool,
    messages: usize,
    end: bool,
    samples: i64,
    first: Option<u64>,
    next: u64,
}
impl Subscriber {
    fn drain(&mut self, wait: u64) {
        let (mut m, mut wait) = (Vec::new(), Duration::from_millis(wait));
        while !self.end && self.c.receive(&mut m, wait) == Ok(true) {
            let m = wire::parse(&m).unwrap();
            if self.messages == 0 {
                self.info_first = m.h.kind == Kind::Info;
            }
            self.messages += 1;
            if m.h.kind == Kind::Info {
                continue;
            }
            if m.h.flags & wire::FLAG_END != 0 {
                self.end = true;
                break;
            }
            assert!(self.first.is_none() || m.h.index == self.next, "in order");
            assert!(matches_pattern(&m));
            self.first.get_or_insert(m.h.index);
            self.next = m.h.index + u64::from(m.h.count);
            self.samples += i64::from(m.h.count);
            wait = Duration::ZERO;
        }
    }
}

#[test]
fn three_subscribers() {
    const CHUNK: i64 = 20_000;
    let ring = Arc::new(SampleRing::new(1 << 20, 4));
    let mut p = Publisher::default();
    p.start(ring.clone(), source(), config("127.0.0.1:0")).unwrap();
    let s = p.status();
    assert!(s.tcp && s.address.starts_with("127.0.0.1:") && s.address != "127.0.0.1:0", "{}", s.address);
    let to = Endpoint::parse(&s.address, false).unwrap();

    let mut subs: Vec<Subscriber> = Vec::new();
    let mut at = 0;
    for k in 0..3 {
        let c = Client::connect(&to, Duration::from_secs(2)).map_err(|e| e.text).unwrap();
        subs.push(Subscriber { c, info_first: false, messages: 0, end: false, samples: 0, first: None, next: 0 });
        // Until the publisher has it, so that it gets all that follows.
        assert!(wait_for(2.0, || p.status().subscribers.len() > k));
        for _ in 0..10 {
            push(&ring, at, CHUNK);
            at += CHUNK;
            sleep_ms(2);
            subs.iter_mut().for_each(|s| s.drain(0));
        }
    }
    p.stop();
    subs.iter_mut().for_each(|s| s.drain(500));
    let st = p.status();
    assert_eq!((st.samples, st.skipped, st.error, st.active), (at, 0, None, false));
    for (k, s) in (0..).zip(&subs) {
        assert!(s.info_first, "subscriber {k}: the info message first");
        assert!(s.end, "subscriber {k}: the end message ({} of {at} samples)", s.next);
        assert_eq!(s.next, at as u64);
        assert!(s.samples >= at - k * 10 * CHUNK, "all from its start on: {}", s.samples);
    }
    assert_eq!(subs[0].samples, at);
}

#[test]
fn listen_errors() {
    let ring = Arc::new(SampleRing::new(4096, 4));
    let (mut a, mut b) = (Publisher::default(), Publisher::default());
    a.start(ring.clone(), source(), config("127.0.0.1:0")).unwrap();
    let e = b.start(ring.clone(), source(), config(&a.status().address)).unwrap_err();
    assert!(e.contains("in use"), "{e}");
    a.stop();
    let e = b.start(ring.clone(), source(), config("192.0.2.1:5600")).unwrap_err();
    assert!(e.contains("udp://"), "{e}");
    let bad = wvt_live::publish::PublishSource { rate: 0.0, ..source() };
    assert_eq!(b.start(ring, bad, config("127.0.0.1:0")).unwrap_err(), "no sample rate");
}
