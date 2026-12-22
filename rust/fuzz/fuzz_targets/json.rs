//! The JSON parser and the typed getters; what it reads must survive a round trip.
#![no_main]
use libfuzzer_sys::fuzz_target;
use wvt_common::json;

fuzz_target!(|data: &[u8]| {
    let Ok(v) = json::parse(data) else { return };
    let _ = (v.number("a", 0.0), v.string("b"), v.boolean("c", false), v.integer("d", -1000, 1000, 0));
    let text = json::write(&v);
    assert_eq!(json::write(&json::parse(&text).unwrap()), text);
});
