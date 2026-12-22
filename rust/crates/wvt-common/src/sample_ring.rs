//! Ring buffer between a device thread (the single producer) and its readers.
//! Samples stay in the device's packed format. Positions are absolute sample
//! counts since the stream started.
//!
//! - Lossy readers (the live spectrum) copy recent samples with [`SampleRing::read`]
//!   and get `false` if the producer overwrote them during the copy.
//! - One lossless gate reader (the recorder). While the gate is open the
//!   producer drops an incoming block instead of overwriting samples the gate
//!   has not consumed yet, and records the loss as a [`Gap`].
//!
//! The lossy read is a seqlock (issue #42). Before it copies a block, the
//! producer publishes where the block will end (`writing`); after it, where
//! the written data ends (`written`). A reader copies, then checks `writing`.
//! The buffer is relaxed 16-bit atomics, so the race that a seqlock has by
//! design is defined behaviour here and needs no `unsafe`. (The C++ ring uses
//! a racy memcpy, and atomics only under ThreadSanitizer.)
use std::sync::atomic::{fence, AtomicBool, AtomicI64, AtomicU16, Ordering::*};
use std::sync::{Mutex, MutexGuard, PoisonError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gap {
    /// The ring position where samples are missing.
    pub at: i64,
    /// The number of samples lost; `None` if unknown.
    pub lost: Option<i64>,
    pub why: String,
}

pub struct SampleRing {
    bps: usize,
    cap: i64,
    buf: Vec<AtomicU16>,
    written: AtomicI64,
    /// The end of the block being copied in; >= `written`.
    writing: AtomicI64,
    gate_open: AtomicBool,
    gate_pos: AtomicI64,
    dropped_device: AtomicI64,
    device_gap_events: AtomicI64,
    dropped_gate: AtomicI64,
    gaps: Mutex<Vec<Gap>>,
}

impl SampleRing {
    /// `capacity` (samples) is rounded up to a power of two. A complex sample
    /// has two parts of the same size, so `bytes_per_sample` is even.
    pub fn new(capacity: i64, bytes_per_sample: usize) -> Self {
        assert!(bytes_per_sample > 0 && bytes_per_sample % 2 == 0, "a complex sample has an even size");
        let cap = capacity.max(1) as u64;
        let cap = cap.next_power_of_two() as i64;
        let words = cap as usize * bytes_per_sample / 2;
        SampleRing {
            bps: bytes_per_sample,
            cap,
            buf: std::iter::repeat_with(|| AtomicU16::new(0)).take(words).collect(),
            written: AtomicI64::new(0),
            writing: AtomicI64::new(0),
            gate_open: AtomicBool::new(false),
            gate_pos: AtomicI64::new(0),
            dropped_device: AtomicI64::new(0),
            device_gap_events: AtomicI64::new(0),
            dropped_gate: AtomicI64::new(0),
            gaps: Mutex::new(Vec::new()),
        }
    }

    pub fn bytes_per_sample(&self) -> usize {
        self.bps
    }
    pub fn capacity(&self) -> i64 {
        self.cap
    }
    pub fn written(&self) -> i64 {
        self.written.load(Acquire)
    }

    // --- producer ----------------------------------------------------------

    /// Adds whole packed samples. Only one thread may push.
    pub fn push(&self, data: &[u8]) {
        debug_assert_eq!(data.len() % self.bps, 0);
        for block in data.chunks((self.cap / 2).max(1) as usize * self.bps) {
            self.push_block(block);
        }
    }

    /// Samples that can be pushed now without dropping any, for producers that
    /// can wait (a file generator) instead of losing data.
    pub fn gate_room(&self) -> i64 {
        if !self.gate_open.load(Acquire) {
            return self.cap;
        }
        self.cap - (self.written() - self.gate_pos.load(Acquire))
    }

    /// Samples lost before they reached the ring (a USB overflow).
    pub fn note_gap(&self, lost: Option<i64>, why: &str) {
        if let Some(n) = lost {
            self.dropped_device.fetch_add(n, Relaxed);
        }
        self.device_gap_events.fetch_add(1, Relaxed);
        self.add_gap(self.written.load(Relaxed), lost, why);
    }

    fn push_block(&self, data: &[u8]) {
        let n = (data.len() / self.bps) as i64;
        let w = self.written.load(Relaxed);
        if self.gate_open.load(Acquire) && w + n - self.gate_pos.load(Acquire) > self.cap {
            self.dropped_gate.fetch_add(n, Relaxed);
            self.add_gap(w, Some(n), "recorder fell behind (storage too slow?)");
            return;
        }
        // Readers must see the new end before any byte of the block.
        self.writing.store(w + n, Relaxed);
        fence(Release);
        let (a, b) = self.span(w, n);
        for (dst, src) in a.iter().chain(b).zip(data.chunks_exact(2)) {
            dst.store(u16::from_ne_bytes([src[0], src[1]]), Relaxed);
        }
        self.written.store(w + n, Release);
    }

    /// The buffer from sample `pos` on, `n` samples in two parts.
    fn span(&self, pos: i64, n: i64) -> (&[AtomicU16], &[AtomicU16]) {
        let words = self.bps / 2;
        let i = (pos & (self.cap - 1)) as usize;
        let first = (n as usize).min(self.cap as usize - i);
        (&self.buf[i * words..(i + first) * words], &self.buf[..(n as usize - first) * words])
    }

    // --- lossy reader ------------------------------------------------------

    /// Copies the samples from `pos` on into `out` (whole samples). False if
    /// any of them are not, or no longer, in the ring; `out` is then garbage.
    #[must_use]
    pub fn read(&self, pos: i64, out: &mut [u8]) -> bool {
        debug_assert_eq!(out.len() % self.bps, 0);
        let n = (out.len() / self.bps) as i64;
        let w = self.written();
        if pos < 0 || n > self.cap || pos + n > w || w - pos > self.cap {
            return false;
        }
        let (a, b) = self.span(pos, n);
        for (src, dst) in a.iter().chain(b).zip(out.chunks_exact_mut(2)) {
            dst.copy_from_slice(&src.load(Relaxed).to_ne_bytes());
        }
        // If the copy saw any byte of a newer block, the fence makes that
        // block's `writing` visible here.
        fence(Acquire);
        self.writing.load(Relaxed) - pos <= self.cap
    }

    // --- gate reader (the recorder) ----------------------------------------

    pub fn open_gate(&self, pos: i64) {
        self.gate_pos.store(pos, Release);
        self.gate_open.store(true, Release);
    }
    pub fn advance_gate(&self, pos: i64) {
        self.gate_pos.store(pos, Release);
    }
    pub fn close_gate(&self) {
        self.gate_open.store(false, Release);
    }

    /// Gaps from index `cursor` on, advancing it. Only gaps that can no longer
    /// grow (the producer has written past them), unless `all`.
    pub fn take_gaps(&self, cursor: &mut usize, all: bool) -> Vec<Gap> {
        let gaps = self.lock_gaps();
        let w = self.written();
        let new: Vec<Gap> = gaps.iter().skip(*cursor).take_while(|g| all || g.at < w).cloned().collect();
        *cursor += new.len();
        new
    }
    pub fn gap_count(&self) -> usize {
        self.lock_gaps().len()
    }

    /// The known count only.
    pub fn dropped_device(&self) -> i64 {
        self.dropped_device.load(Relaxed)
    }
    pub fn device_gap_events(&self) -> i64 {
        self.device_gap_events.load(Relaxed)
    }
    pub fn dropped_gate(&self) -> i64 {
        self.dropped_gate.load(Relaxed)
    }

    fn lock_gaps(&self) -> MutexGuard<'_, Vec<Gap>> {
        self.gaps.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn add_gap(&self, at: i64, lost: Option<i64>, why: &str) {
        let mut gaps = self.lock_gaps();
        // Losses in a row at one position (the producer did not advance) are one gap.
        if let Some(g) = gaps.last_mut().filter(|g| g.at == at && g.why == why) {
            g.lost = g.lost.zip(lost).map(|(a, b)| a + b);
            return;
        }
        gaps.push(Gap { at, lost, why: why.into() });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(from: i64, n: i64) -> Vec<u8> {
        (from..from + n).flat_map(|i| (i as u32).to_ne_bytes()).collect()
    }

    #[test]
    fn wraps_and_expires() {
        let r = SampleRing::new(1000, 4);
        assert_eq!(r.capacity(), 1024);
        r.push(&ramp(0, 3000));
        let mut out = vec![0; 1024 * 4];
        assert!(r.read(3000 - 1024, &mut out));
        assert_eq!(out, ramp(3000 - 1024, 1024));
        assert!(!r.read(3000 - 1025, &mut out[..4]), "overwritten");
        assert!(!r.read(2999, &mut out[..8]), "not written yet");
    }

    #[test]
    fn the_gate_drops_new_samples() {
        let r = SampleRing::new(1024, 4);
        r.push(&ramp(0, 100));
        r.open_gate(100);
        assert_eq!(r.gate_room(), 1024);
        for _ in 0..4 {
            r.push(&ramp(0, 512));
        }
        assert_eq!((r.written(), r.dropped_gate()), (1124, 1024));
        r.note_gap(None, "overflow");
        let mut cursor = 0;
        assert!(r.take_gaps(&mut cursor, false).is_empty(), "these can still grow");
        let gaps = r.take_gaps(&mut cursor, true);
        assert_eq!(gaps[0], Gap { at: 1124, lost: Some(1024), why: "recorder fell behind (storage too slow?)".into() });
        assert_eq!(gaps[1].lost, None);
        r.close_gate();
        r.push(&ramp(0, 512));
        assert_eq!(r.written(), 1636);
    }

    /// A read that returns true never holds samples of two passes. Half of the
    /// reads are at the old edge of the ring, where the producer is about to
    /// write, so that they collide with it.
    #[test]
    fn no_torn_reads() {
        const CAP: i64 = 4096;
        const N: i64 = 128;
        let r = SampleRing::new(CAP, 4);
        let stop = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                let block: Vec<Vec<u8>> = (0..64).map(|k| ramp(k * 64, 64)).collect();
                for k in 0.. {
                    if stop.load(Relaxed) {
                        break;
                    }
                    // 65 samples: a piece of a ramp, then the number of the block.
                    r.push(&block[k % 64]);
                    r.push(&(k as u32).to_ne_bytes());
                }
            });
            let (mut good, mut torn, mut out) = (0u32, 0u32, vec![0; N as usize * 4]);
            let start = std::time::Instant::now();
            while start.elapsed() < std::time::Duration::from_secs(1) {
                let back = if (good + torn) % 2 == 0 { 2 * N } else { CAP };
                let pos = r.written() - back;
                if pos < 0 {
                    continue;
                }
                if !r.read(pos, &mut out) {
                    torn += 1;
                    continue;
                }
                good += 1;
                for (i, x) in out.chunks_exact(4).enumerate() {
                    let (k, at) = ((pos + i as i64) / 65, (pos + i as i64) % 65);
                    let want = if at == 64 { k } else { k % 64 * 64 + at };
                    assert_eq!(u32::from_ne_bytes(x.try_into().unwrap()), want as u32);
                }
            }
            stop.store(true, Relaxed);
            assert!(good > 100 && torn > 100, "both kinds of read happened: {good} good, {torn} refused");
        });
    }
}
