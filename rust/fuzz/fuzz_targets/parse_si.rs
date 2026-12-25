//! The "2.4M" / "915 MHz" number parser.
#![no_main]
use libfuzzer_sys::fuzz_target;
use wvt_common::num;

fuzz_target!(|data: &[u8]| {
    if let Some(v) = num::parse_si(data) {
        assert!(v.is_finite());
        num::fmt_si(v, "Hz", 6);
    }
});
