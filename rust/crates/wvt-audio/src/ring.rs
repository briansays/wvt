//! Mono samples from the thread of the demodulator to the callback of the sound card.
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering::*};

/// One thread pushes and one pops. Positions count samples from the start. The reader
/// never waits and takes no memory.
pub struct AudioRing {
    /// The bits of the samples; a power of two of them.
    buf: Vec<AtomicU32>,
    written: AtomicI64,
    read: AtomicI64,
    skip: AtomicI64,
}
impl AudioRing {
    pub fn new(capacity: usize) -> AudioRing {
        let buf = (0..capacity.next_power_of_two()).map(|_| AtomicU32::new(0)).collect();
        AudioRing { buf, written: AtomicI64::new(0), read: AtomicI64::new(0), skip: AtomicI64::new(0) }
    }
    fn at(&self, pos: i64) -> &AtomicU32 {
        &self.buf[pos as usize & (self.buf.len() - 1)]
    }
    pub fn capacity(&self) -> usize {
        self.buf.len()
    }
    pub fn written(&self) -> i64 {
        self.written.load(Acquire)
    }
    pub fn read_pos(&self) -> i64 {
        self.read.load(Acquire)
    }
    pub fn fill(&self) -> usize {
        // First: what is read later cannot be more than what was written.
        let read = self.read_pos();
        (self.written() - read).max(0) as usize
    }

    /// Pushes what fits. Returns how many.
    pub fn push(&self, x: &[f32]) -> usize {
        let w = self.written.load(Relaxed);
        let n = x.len().min(self.capacity() - self.fill());
        for (pos, v) in (w..).zip(&x[..n]) {
            self.at(pos).store(v.to_bits(), Relaxed);
        }
        self.written.store(w + n as i64, Release);
        n
    }
    /// The reader leaves out the samples before `pos` (all: `written()`).
    pub fn skip_to(&self, pos: i64) {
        self.skip.fetch_max(pos, AcqRel);
    }

    /// Takes up to `out.len()` samples. Returns how many.
    pub fn pop(&self, out: &mut [f32]) -> usize {
        let w = self.written();
        let r = self.read.load(Relaxed).max(self.skip.load(Acquire).min(w));
        let n = out.len().min((w - r) as usize);
        for (pos, o) in (r..).zip(&mut out[..n]) {
            *o = f32::from_bits(self.at(pos).load(Relaxed));
        }
        self.read.store(r + n as i64, Release);
        n
    }
}
