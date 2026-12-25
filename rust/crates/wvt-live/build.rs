//! Builds libzmq 4.3.5 with the draft API (RADIO and DISH), which packages of libzmq
//! usually do not have, and finds the libraries of the radios.
#[cfg(any(feature = "bb60", feature = "skiq"))]
use std::path::{Path, PathBuf};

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
    simulator("bb_api_log", "../../sim/bb_sim");
    if cfg!(feature = "bb60-sim") {
        return;
    }
    println!("cargo:rerun-if-env-changed=SIGNALHOUND_SDK_DIR");
    let header = "device_apis/bb_series/include/bb_api.h";
    let given = folder_from("BB_API_DIR");
    let sdk = given.clone().or_else(|| folder_from("SIGNALHOUND_SDK_DIR")).or_else(|| {
        let home = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("signal_hound_sdk"));
        let folders = [Some(PathBuf::from("../../../third_party/signal_hound_sdk")), home];
        folders.into_iter().flatten().find(|d| d.join(header).exists())
    });
    let Some(sdk) = sdk else {
        panic!(
            "the feature bb60 needs the Signal Hound SDK: in third_party/signal_hound_sdk (with device_apis/), in \
             ~/signal_hound_sdk, or in the folder SIGNALHOUND_SDK_DIR"
        );
    };
    let Some((library, version)) = bb_library(&sdk, given.is_some()) else {
        panic!("no bb_api library for this system and processor in {}", sdk.display());
    };
    println!("cargo:rerun-if-changed={}", library.display());

    // A copy with the names that the linker and the loader look for. wvt-cli puts it next to the program.
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("bb_api");
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out).unwrap();
    let copy = |from: &Path, name: &str| {
        let to = out.join(name);
        std::fs::copy(from, &to).unwrap_or_else(|e| panic!("cannot copy {}: {e}", from.display()));
        to
    };
    let beside = library.parent().unwrap();
    let major = version.first().copied().unwrap_or(5);
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("windows") => {
            copy(&library, "bb_api.lib");
            for name in ["bb_api.dll", "ftd2xx.dll"] {
                if beside.join(name).exists() {
                    copy(&beside.join(name), name);
                }
            }
        }
        Ok("macos") => {
            // Its own name has no folder, so the loader would not look next to the program.
            let name = format!("libbb_api.{major}.dylib");
            let to = copy(&library, &name);
            run("install_name_tool", &["-id".as_ref(), format!("@rpath/{name}").as_ref(), to.as_ref()]);
            run("codesign", &["--force".as_ref(), "--sign".as_ref(), "-".as_ref(), to.as_ref()]);
            copy(&to, "libbb_api.dylib");
        }
        _ => {
            copy(&library, &format!("libbb_api.so.{major}"));
            copy(&library, "libbb_api.so");
            if beside.join("libftd2xx.so").exists() {
                copy(&beside.join("libftd2xx.so"), "libftd2xx.so");
            }
            println!("cargo:rustc-link-arg=-Wl,-rpath-link,{}", out.display());
        }
    }
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=bb_api");
    println!("cargo:bb_api={}", out.display());
}

/// A folder in the environment. One that is not absolute is relative to rust/, where cargo runs.
#[cfg(any(feature = "bb60", feature = "skiq"))]
fn folder_from(name: &str) -> Option<PathBuf> {
    let dir = std::env::var_os(name).filter(|v| !v.is_empty())?;
    let dir = Path::new("../..").join(dir);
    assert!(dir.is_dir(), "{name}: there is no folder {}", dir.display());
    Some(dir)
}

/// The numbers at the end of a name: 5.0.9 of libbb_api.so.5.0.9, 4.26.0 of sidekiq_sdk_v4.26.0.
#[cfg(any(feature = "bb60", feature = "skiq"))]
fn version_of(name: &str) -> Vec<u32> {
    let start = name.rfind(|c: char| c != '.' && !c.is_ascii_digit()).map_or(0, |i| i + 1);
    name[start..].split('.').filter_map(|n| n.parse().ok()).collect()
}

/// The newest bb_api in a folder for the target, and its version (not on Windows). `any`: the user
/// chose the folder for its processor.
#[cfg(feature = "bb60")]
fn bb_library(sdk: &Path, any: bool) -> Option<(PathBuf, Vec<u32>)> {
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arm = std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("aarch64");
    let mut files = Vec::new();
    let mut folders = vec![sdk.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            match entry.file_type() {
                Ok(t) if t.is_dir() => folders.push(entry.path()),
                Ok(t) if t.is_file() => files.push(entry.path()),
                _ => {}
            }
        }
    }
    files.sort();
    let mut best: Option<(PathBuf, Vec<u32>)> = None;
    for file in files {
        let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let place = file.strip_prefix(sdk).unwrap_or(&file).to_string_lossy().to_lowercase().replace('\\', "/");
        let (fits, version) = match os.as_str() {
            // The SDK has a folder for each Visual Studio, and in it one for each processor.
            "windows" => {
                let year = place.split('/').find_map(|p| p.strip_prefix("vs")?.parse().ok());
                (name == "bb_api.lib" && (any || (!arm && place.contains("/x64/"))), vec![year.unwrap_or(0)])
            }
            "macos" => {
                let version = name.strip_suffix(".dylib").map(version_of).unwrap_or_default();
                (name.starts_with("libbb_api") && name.ends_with(".dylib") && (any || arm), version)
            }
            // Ubuntu 14.04 has the old version 3 API.
            _ => {
                let for_arm = place.contains("aarch64") || place.contains("arm64");
                (
                    name.starts_with("libbb_api.so") && !place.contains("14.04") && (any || for_arm == arm),
                    version_of(&name),
                )
            }
        };
        if fits && best.as_ref().is_none_or(|(_, v)| version > *v) {
            best = Some((file, version));
        }
    }
    // The year of Visual Studio is not a version of the library.
    best.map(|(file, version)| (file, if os == "windows" { Vec::new() } else { version }))
}

#[cfg(feature = "bb60")]
fn run(program: &str, args: &[&std::ffi::OsStr]) {
    let done = std::process::Command::new(program).args(args).output();
    match done {
        Ok(o) if o.status.success() => {}
        Ok(o) => panic!("{program} failed: {}", String::from_utf8_lossy(&o.stderr)),
        Err(e) => panic!("cannot start {program}: {e}"),
    }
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

/// The SDK in a folder: the folder itself, or the newest sidekiq_sdk_v* in it.
#[cfg(feature = "skiq")]
fn skiq_sdk(folder: &Path) -> Option<PathBuf> {
    let is_sdk = |d: &Path| d.join("sidekiq_core/inc/sidekiq_api.h").exists();
    if is_sdk(folder) {
        return Some(folder.to_path_buf());
    }
    let inside = std::fs::read_dir(folder).ok()?.flatten().map(|e| e.path());
    let name = |d: &PathBuf| d.file_name().unwrap_or_default().to_string_lossy().into_owned();
    inside.filter(|d| name(d).starts_with("sidekiq_sdk_v") && is_sdk(d)).max_by_key(|d| version_of(&name(d)))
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
        shim("../../sim/skiq_sim".as_ref());
        #[cfg(feature = "skiq-sim")]
        simulator("skiq_api_log", "../../sim/skiq_sim");
        return;
    }
    let home = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("sidekiq_sdk_current"));
    let dir = match folder_from("SIDEKIQ_SDK_DIR") {
        Some(dir) => skiq_sdk(&dir),
        None => home.and_then(|d| skiq_sdk(&d)).or_else(|| skiq_sdk("../../../third_party/sidekiq_sdk".as_ref())),
    };
    let Some(dir) = dir else {
        panic!(
            "the feature skiq needs the Sidekiq SDK: in third_party/sidekiq_sdk/sidekiq_sdk_v<version> (with \
             sidekiq_core/), in ~/sidekiq_sdk_current, or in the folder SIDEKIQ_SDK_DIR"
        );
    };
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let build = if arch == "x86_64" { "x86_64.gcc" } else { &arch };
    shim(&dir.join("sidekiq_core/inc"));
    // Absolute: the compiler does not run in the folder of this script.
    let lib = dir.join("lib").canonicalize().unwrap_or_else(|e| panic!("{}/lib: {e}", dir.display()));
    println!("cargo:rustc-link-search=native={}", lib.display());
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
