#![allow(dead_code)] // each test file uses a part
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use wvt_common::sample_ring::SampleRing;
use wvt_live::device::{Device, Sink};
use wvt_live::publish::{PublishConfig, PublishSource};
use wvt_net::format::{self, StreamFormat};
use wvt_net::wire::{Info, Message};

pub fn wait_for(seconds: f64, mut ok: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs_f64(seconds);
    while Instant::now() < end {
        if ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    ok()
}
pub fn sleep_ms(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

/// A format of the repository's config folder.
pub fn example(id: &str) -> StreamFormat {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../config");
    format::resolve(dir.as_bytes(), id).unwrap()
}
pub fn parsed(text: &str) -> StreamFormat {
    format::parse(text.as_bytes(), b"zmq_test.ini").format.unwrap()
}

pub fn config(address: &str) -> PublishConfig {
    PublishConfig { address: address.into(), ttl: 1, format: StreamFormat::builtin() }
}
pub fn source() -> PublishSource {
    PublishSource {
        fmt: wvt_io::format::SampleFormat::Ci16,
        rate: 1e6,
        fc: 100e6,
        gain: 30.0,
        agc: false,
        info: Info { driver: "sim".into(), description: "check source".into() },
    }
}

/// The test pattern: sample k is (k & 0x7fff, (k >> 15) & 0x7fff).
pub fn pattern(from: i64, n: i64) -> Vec<u8> {
    let one = |k: i64| [(k & 0x7fff) as i16, ((k >> 15) & 0x7fff) as i16];
    (from..from + n).flat_map(one).flat_map(i16::to_le_bytes).collect()
}
pub fn push(ring: &SampleRing, from: i64, n: i64) {
    ring.push(&pattern(from, n));
}
pub fn matches_pattern(m: &Message) -> bool {
    m.samples == pattern(m.h.index as i64, m.h.count.into())
}

/// What a started device delivered.
#[derive(Default)]
pub struct Received {
    pub bytes: Vec<u8>,
    pub gaps: Vec<(Option<i64>, String)>,
}
struct Collect(Arc<Mutex<Received>>);
impl Sink for Collect {
    fn data(&mut self, samples: &[u8]) {
        self.0.lock().unwrap().bytes.extend_from_slice(samples);
    }
    fn gap(&mut self, lost: Option<i64>, why: &str) {
        self.0.lock().unwrap().gaps.push((lost, why.into()));
    }
    fn retune(&mut self, _: f64) {}
}
/// Runs the device until `done`, at most 15 s: a busy computer can be slow.
pub fn receive(dev: &dyn Device, done: impl Fn(&Received) -> bool) -> Received {
    let r = Arc::<Mutex<Received>>::default();
    dev.start(Box::new(Collect(r.clone()))).unwrap();
    let ok = wait_for(15.0, || done(&r.lock().unwrap()));
    dev.stop();
    let r = std::mem::take(&mut *r.lock().unwrap());
    assert!(ok, "{} bytes and {} gaps in 15 s", r.bytes.len(), r.gaps.len());
    r
}
/// Throws the samples away.
pub struct Nothing;
impl Sink for Nothing {
    fn data(&mut self, _: &[u8]) {}
    fn gap(&mut self, _: Option<i64>, _: &str) {}
    fn retune(&mut self, _: f64) {}
}

/// The variables of a simulated radio library, and its log. The tests that have one run one
/// after the other.
pub struct SimEnv {
    log: tempfile::NamedTempFile,
    _one: MutexGuard<'static, ()>,
}
impl SimEnv {
    /// `set`: the names without the name of the simulator, and values.
    pub fn new(sim: &str, set: &[(&str, &str)]) -> SimEnv {
        static ONE: Mutex<()> = Mutex::new(());
        let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        let old = std::env::vars_os().map(|(n, _)| n).filter(|n| n.to_str().is_some_and(|n| n.starts_with(sim)));
        old.for_each(|n| std::env::remove_var(n));
        for (name, v) in set {
            std::env::set_var(format!("{sim}{name}"), v);
        }
        let log = tempfile::NamedTempFile::new().unwrap();
        std::env::set_var(format!("{sim}_LOG"), log.path());
        SimEnv { log, _one: one }
    }
    /// The calls to the library.
    pub fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.log.path()).unwrap().lines().map(String::from).collect()
    }
}
/// I and Q of 16 bits, as numbers up to 1.
pub fn ci16(b: &[u8]) -> Vec<[f32; 2]> {
    let one = |b: &[u8]| f32::from(i16::from_ne_bytes([b[0], b[1]])) / 32768.0;
    b.chunks_exact(4).map(|s| [one(s), one(&s[2..])]).collect()
}
/// The strongest frequency, as an offset from the center.
pub fn peak_offset(x: &[[f32; 2]], rate: f64) -> f64 {
    let n = x.len();
    let mut b = x.to_vec();
    wvt_dsp::fft::Fft::get(n).forward(&mut b);
    let power = |s: &[f32; 2]| s[0] * s[0] + s[1] * s[1];
    let best = (0..n).max_by(|a, c| power(&b[*a]).total_cmp(&power(&b[*c]))).unwrap();
    let k = if best >= n / 2 { best as f64 - n as f64 } else { best as f64 };
    k * rate / n as f64
}
