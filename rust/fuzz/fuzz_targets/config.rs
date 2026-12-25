//! The configuration file parser, with the inputs of tools/fuzz/fuzz_config.cpp.
#![no_main]
#![allow(dead_code)] // the rest of the two modules, which are those of the program
use libfuzzer_sys::fuzz_target;

#[path = "../../crates/wvt-cli/src/cli.rs"]
mod cli;
#[path = "../../crates/wvt-cli/src/config.rs"]
mod config;

fuzz_target!(|data: &[u8]| {
    let (config, _) = config::Config::parse(data, "fuzz.conf");
    config.file_text();
    config.show_text(&Default::default());
});
