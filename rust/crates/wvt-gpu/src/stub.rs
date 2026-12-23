//! In a build without the feature `gpu`.
use wvt_io::format::{Cf32, FormatParams};

use crate::{CancelFn, ChanJob, Info, Limits, SpecJob, Status};

pub const BUILT: bool = false;
pub const NAME: &str = "";

pub fn probe(_: Option<u32>) -> Info {
    Info { reason: "built without GPU support".into(), ..Default::default() }
}
pub fn list() -> Vec<String> {
    vec!["none (built without GPU support)".into()]
}
pub fn limits() -> Limits {
    Limits::default()
}
pub fn spectrogram(_: &SpecJob, _: &mut [f32], _: CancelFn) -> Status {
    Status::Unavailable
}
pub fn channelize(_: &ChanJob, _: &mut [Cf32], _: CancelFn) -> Status {
    Status::Unavailable
}
pub fn fft_batch(_: &mut [Cf32], _: usize, _: bool, _: CancelFn) -> Status {
    Status::Unavailable
}
pub struct Live;
impl Live {
    pub fn new() -> Option<Live> {
        None
    }
    pub fn run(&mut self, _: &[u8], _: &FormatParams, _: &[f32], _: &mut [f32]) -> Status {
        Status::Unavailable
    }
}
