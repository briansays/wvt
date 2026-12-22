//! What a server sends to a subscriber on TCP, and TCP addresses.
#![no_main]
use libfuzzer_sys::fuzz_target;
use wvt_net::tcp::{Endpoint, FrameReader, MAX_MESSAGE};
use wvt_net::wire;

fuzz_target!(|data: &[u8]| {
    // In two pieces, at a point that the input chooses.
    let cut = data.first().map_or(0, |&b| usize::from(b) % (data.len() + 1));
    let mut r = FrameReader::default();
    r.feed(&data[..cut]);
    r.feed(&data[cut..]);
    let mut total = 0;
    while let Ok(Some(m)) = r.next_message() {
        assert!(!m.is_empty() && m.len() <= MAX_MESSAGE);
        total += m.len() + 4;
        let _ = wire::parse(m);
    }
    assert!(total <= data.len());
    for listen in [false, true] {
        if let Ok(e) = Endpoint::parse(&String::from_utf8_lossy(data), listen) {
            assert_eq!(Endpoint::parse(&e.to_string(), listen), Ok(e));
        }
    }
});
