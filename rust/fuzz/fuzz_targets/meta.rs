//! `guess_meta`, with the inputs of tools/fuzz/fuzz_meta.cpp. The first byte
//! picks the kind: even = a file name, 1 mod 4 = the text of a .sigmf-meta
//! file, 3 mod 4 = a BLUE file, which is then opened and read too.
#![no_main]
use libfuzzer_sys::fuzz_target;
use std::path::PathBuf;
use std::sync::LazyLock;
use wvt_common::os;
use wvt_io::{format::FormatParams, iq_file::IqFile, meta::guess_meta};

static DIR: LazyLock<PathBuf> = LazyLock::new(|| tempfile::tempdir().unwrap().keep());

fuzz_target!(|data: &[u8]| {
    let Some((&kind, data)) = data.split_first() else { return };
    if kind & 1 == 0 {
        // A real file name: at most 255 bytes, no '/' or NUL.
        let name = data.iter().copied().filter(|&c| c != b'/' && c != 0).take(255);
        guess_meta(&b"/nonexistent-wvt-fuzz/".iter().copied().chain(name).collect::<Vec<u8>>());
        return;
    }
    let blue = kind & 3 == 3;
    let file = DIR.join(if blue { "x.tmp" } else { "x.sigmf-meta" });
    std::fs::write(&file, data).unwrap();
    let path = os::from_path(&file);
    let g = guess_meta(&path);
    if blue {
        let mut fp = FormatParams::default();
        g.apply(&mut fp);
        let f = IqFile::open(&path).unwrap();
        let mut s = [[0.0; 2]; 16];
        f.read(&fp, 0, &mut s);
        f.read(&fp, f.num_samples(&fp) - 8, &mut s);
    }
});
