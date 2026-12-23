//! The git commit and the version tag for the log file, as cmake/build_info.cmake finds them;
//! and for Windows, the manifest and the version of the programs.
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok().filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// rust/package/windows/wvt.rc: UTF-8 for the C libraries, long paths, no scaled bitmaps.
fn windows_resources() {
    let rc = "../../package/windows/wvt.rc";
    println!("cargo::rerun-if-changed={rc}");
    println!("cargo::rerun-if-changed=../../package/windows/wvt.manifest");
    println!("cargo::rerun-if-env-changed=WVT_ZMQ_NO_BUILD");
    // Not for lints of another target (see wvt-live), which may have no resource compiler.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var_os("WVT_ZMQ_NO_BUILD").is_none()
    {
        if let Err(e) = embed_resource::compile(rc, embed_resource::NONE).manifest_required() {
            panic!("{e}");
        }
    }
}

fn main() {
    windows_resources();
    println!("cargo::rerun-if-changed=src");
    for name in ["HEAD", "logs/HEAD"] {
        if let Some(path) = git(&["rev-parse", "--git-path", name]) {
            println!("cargo::rerun-if-changed={path}");
        }
    }
    for name in ["WVT_BUILD_HASH", "WVT_BUILD_TAG"] {
        println!("cargo::rerun-if-env-changed={name}");
    }
    // A build without the .git folder can give the values in the environment.
    let env = |name| std::env::var(name).ok().filter(|v| !v.is_empty());
    let (hash, tag) = if let Some(hash) = env("WVT_BUILD_HASH") {
        (hash, env("WVT_BUILD_TAG"))
    } else if let Some(mut hash) = git(&["rev-parse", "--short", "HEAD"]) {
        if git(&["status", "--porcelain", "--untracked-files=no"]).is_some_and(|s| !s.is_empty()) {
            hash += "-dirty";
        }
        (hash, git(&["describe", "--tags", "--exact-match", "HEAD"]))
    } else {
        ("unknown".into(), None)
    };
    println!("cargo::rustc-env=WVT_BUILD={hash}{}", tag.map_or(String::new(), |t| format!(" ({t})")));
}
