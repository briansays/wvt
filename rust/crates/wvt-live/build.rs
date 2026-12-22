//! Builds libzmq 4.3.5 with the draft API (RADIO and DISH), which packages of libzmq
//! usually do not have.
fn main() {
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
