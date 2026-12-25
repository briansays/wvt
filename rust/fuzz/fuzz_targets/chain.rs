//! Chain files, and the check of the parameters that they give.
#![no_main]
use libfuzzer_sys::fuzz_target;
use wvt_siggen::{chain, params::WaveformParams};

fuzz_target!(|data: &[u8]| {
    let mut p = WaveformParams::default();
    if chain::from_json(data, b"/d/x.wvtchain.json", &mut p).is_ok() {
        p.check();
        let mut q = WaveformParams::default();
        chain::from_json(&chain::to_json(&p, b"/d"), b"/d/x.wvtchain.json", &mut q).unwrap();
    }
});
