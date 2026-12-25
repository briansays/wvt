//! The Rust port of `src/common`.
//!
//! Text that comes from a file or a path is a byte string ([`bstr::BString`]),
//! as `std::string` is in the C++ code: a sidecar file with Latin-1 text keeps
//! its bytes when wvt rewrites it. Messages for people are `String`.
#[macro_use]
pub mod log;
pub mod json;
pub mod num;
pub mod os;
pub mod progress;
pub mod sample_ring;
pub mod time;

pub use bstr;
