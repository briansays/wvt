//! Builds libzmq 4.3.5 with the draft API (RADIO and DISH), which packages of libzmq
//! usually do not have, and finds the libraries of the radios.
fn main() {
    println!("cargo:rerun-if-env-changed=WVT_RADIO_NO_LINK");
    // For the C++ program, which links the libraries of the radios.
    if std::env::var_os("WVT_RADIO_NO_LINK").is_none() {
        #[cfg(feature = "rtlsdr")]
        rtlsdr();
        #[cfg(feature = "bb60")]
        bb60();
        #[cfg(feature = "uhd")]
        uhd();
        #[cfg(feature = "skiq")]
        skiq();
    }
    println!("cargo:rerun-if-env-changed=WVT_ZMQ_NO_BUILD");
    #[cfg(feature = "zmq")]
    // For lints of another target, without a C++ compiler for it: nothing links then.
    if std::env::var_os("WVT_ZMQ_NO_BUILD").is_none() {
        // The warnings of libzmq are not about wvt.
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
            for name in ["CFLAGS", "CXXFLAGS"] {
                std::env::set_var(name, std::env::var(name).unwrap_or_default() + " -w");
            }
        }
        zeromq_src::Build::new().enable_draft(true).build();
        // libzmq makes a security descriptor for its socket pairs.
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
            println!("cargo:rustc-link-lib=advapi32");
        }
    }
}

/// Builds rust/sim/<name>.cpp with the headers in a folder.
#[cfg(any(feature = "rtlsdr-sim", feature = "bb60-sim", feature = "uhd-sim", feature = "skiq-sim"))]
fn simulator(name: &str, headers: &str) {
    for used in ["../../sim", headers] {
        println!("cargo:rerun-if-changed={used}");
    }
    cc::Build::new()
        .cpp(true)
        .std("c++17")
        .include(headers)
        .file(format!("../../sim/{name}.cpp"))
        .flag_if_supported("-Wno-unused-parameter")
        .compile(&format!("wvt_{name}"));
}

/// Finds bb_api, or builds the simulated one.
#[cfg(feature = "bb60")]
fn bb60() {
    println!("cargo:rerun-if-env-changed=BB_API_DIR");
    #[cfg(feature = "bb60-sim")]
    simulator("bb_api_log", "../../../tools/bb_sim");
    if cfg!(feature = "bb60-sim") {
        return;
    }
    let Some(dir) = std::env::var_os("BB_API_DIR") else {
        panic!("the feature bb60 needs BB_API_DIR, the folder with the bb_api library of the Signal Hound SDK");
    };
    println!("cargo:rustc-link-search=native={}", dir.to_string_lossy());
    println!("cargo:rustc-link-lib=bb_api");
}

/// Finds UHD, or builds the simulated one.
#[cfg(feature = "uhd")]
fn uhd() {
    println!("cargo:rerun-if-env-changed=UHD_DIR");
    #[cfg(feature = "uhd-sim")]
    simulator("uhd_sim", "../../sim");
    if cfg!(feature = "uhd-sim") {
        return;
    }
    if let Some(dir) = std::env::var_os("UHD_DIR") {
        println!("cargo:rustc-link-search=native={}", std::path::Path::new(&dir).join("lib").display());
        println!("cargo:rustc-link-lib=uhd");
    } else if let Err(e) = pkg_config::probe_library("uhd") {
        panic!("the feature uhd needs UHD (libuhd-dev, brew install uhd, or UHD_DIR): {e}");
    }
}

/// Builds the shim with the header of the SDK and finds libsidekiq, or builds the simulated one.
#[cfg(feature = "skiq")]
fn skiq() {
    println!("cargo:rerun-if-env-changed=SIDEKIQ_SDK_DIR");
    println!("cargo:rerun-if-changed=../../cpp/skiq_shim.cpp");
    let shim = |headers: &std::path::Path| {
        cc::Build::new()
            .cpp(true)
            .std("c++17")
            .include(headers)
            .file("../../cpp/skiq_shim.cpp")
            .compile("wvt_skiq_shim");
    };
    // The shim calls the library, so it comes first.
    if cfg!(feature = "skiq-sim") {
        shim("../../../tools/skiq_sim".as_ref());
        #[cfg(feature = "skiq-sim")]
        simulator("skiq_api_log", "../../../tools/skiq_sim");
        return;
    }
    let Some(dir) = std::env::var_os("SIDEKIQ_SDK_DIR").map(std::path::PathBuf::from) else {
        panic!("the feature skiq needs SIDEKIQ_SDK_DIR, the folder of the Sidekiq SDK (with sidekiq_core/)");
    };
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let build = if arch == "x86_64" { "x86_64.gcc" } else { &arch };
    shim(&dir.join("sidekiq_core/inc"));
    println!("cargo:rustc-link-search=native={}", dir.join("lib").display());
    println!("cargo:rustc-link-lib=static=sidekiq__{build}");
    // Those of the system, not the old ones in the SDK, which librtlsdr and UHD cannot use.
    for name in ["libusb-1.0", "glib-2.0", "libtirpc"] {
        if let Err(e) = pkg_config::probe_library(name) {
            panic!("the feature skiq needs libusb-1.0-0-dev, libglib2.0-dev and libtirpc-dev: {e}");
        }
    }
    for name in ["rt", "dl", "m", "stdc++"] {
        println!("cargo:rustc-link-lib={name}");
    }
}

/// Finds librtlsdr, or builds the simulated one.
#[cfg(feature = "rtlsdr")]
fn rtlsdr() {
    println!("cargo:rerun-if-env-changed=RTLSDR_DIR");
    #[cfg(feature = "rtlsdr-sim")]
    simulator("rtlsdr_sim", "../../sim");
    if cfg!(feature = "rtlsdr-sim") {
        return;
    }
    if let Some(dir) = std::env::var_os("RTLSDR_DIR") {
        let lib = std::path::Path::new(&dir).join("lib");
        println!("cargo:rustc-link-search=native={}", lib.display());
        // Some builds for Windows have the prefix in the name.
        let name = if lib.join("librtlsdr.lib").exists() { "librtlsdr" } else { "rtlsdr" };
        println!("cargo:rustc-link-lib={name}");
    } else if let Err(e) = pkg_config::Config::new().atleast_version("0.6").probe("librtlsdr") {
        panic!("the feature rtlsdr needs librtlsdr (librtlsdr-dev, brew install librtlsdr, or RTLSDR_DIR): {e}");
    }
}
