//! Messages of the network stream, from any sender, and UDP addresses.
#![no_main]
use libfuzzer_sys::fuzz_target;
use wvt_net::wire::{pack_info, parse, Kind, Tracker, UdpAddress};

fuzz_target!(|data: &[u8]| {
    if let Ok(m) = parse(data) {
        if m.h.kind == Kind::Data {
            assert_eq!(m.samples.len(), m.h.count as usize * m.h.fmt.bytes());
        } else {
            assert_eq!(parse(&pack_info(&m.h, &m.info)).unwrap().info, m.info);
        }
        let mut t = Tracker::default();
        t.next(&m.h);
        t.next(&m.h);
    }
    if let Ok(a) = UdpAddress::parse(&String::from_utf8_lossy(data)) {
        assert_eq!(UdpAddress::parse(&a.to_string()), Ok(a));
    }
});
