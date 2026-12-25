//! Many FFTs of one size (`fftBlocks` of the C++ code): on the GPU when it is usable and the
//! job is large enough (issue #111), else on the CPU threads.
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use crate::analysis::mul_conj;
use crate::engine::CancelFn;
use crate::fft::Fft;
use crate::parallel::{parallel_chunks, parallel_map};
use crate::Cf32;

/// The points of a batch for the GPU.
const BATCH: usize = 1 << 23;

/// The job of a batch of FFTs.
#[derive(Clone, Copy)]
pub(crate) struct Fourier<'a> {
    /// The points of an FFT.
    pub n: usize,
    pub cancelled: CancelFn<'a>,
    /// Set when the GPU did some.
    pub gpu: &'a AtomicBool,
}
impl Fourier<'_> {
    fn wants_gpu(&self, count: usize) -> bool {
        let l = wvt_gpu::limits();
        self.n >= l.fft_min_size && (self.n * count) as f64 >= l.fft_min_points && wvt_gpu::fft_usable()
    }
    /// Transforms `d`, FFTs one after the other, in place on the GPU: forward (e^-i) or inverse
    /// (e^+i), not scaled. `Some(false)`: cancelled. `None`: `d` is as before, for the CPU.
    fn on_gpu(&self, d: &mut [Cf32], inverse: bool) -> Option<bool> {
        if d.is_empty() || !self.wants_gpu(d.len() / self.n) {
            return None;
        }
        match wvt_gpu::fft_batch(d, self.n, inverse, self.cancelled) {
            wvt_gpu::Status::Done => {
                self.gpu.store(true, Relaxed);
                Some(true)
            }
            wvt_gpu::Status::Cancelled => Some(false),
            _ => None,
        }
    }
    /// The same on the GPU or the CPU. False when cancelled.
    pub fn blocks(&self, d: &mut [Cf32], inverse: bool) -> bool {
        self.on_gpu(d, inverse).unwrap_or_else(|| self.on_cpu(d, inverse))
    }
    fn on_cpu(&self, d: &mut [Cf32], inverse: bool) -> bool {
        let fft = Fft::get(self.n);
        let aborted = AtomicBool::new(false);
        parallel_chunks(d, self.n, 1, |_, part| {
            for (k, x) in part.chunks_exact_mut(self.n).enumerate() {
                if k & 63 == 0 && (self.cancelled)() {
                    aborted.store(true, Relaxed);
                    return;
                }
                if inverse {
                    inverse_fft(&fft, x);
                } else {
                    fft.forward(x);
                }
            }
        });
        !aborted.into_inner()
    }

    /// The FFTs of `count` blocks when the GPU does them; `None`: the caller does each on its
    /// thread, which on the CPU is faster than all of them after each other.
    pub fn batch(&self, count: usize, fill: impl Fn(usize, &mut [Cf32]) + Sync) -> Option<Vec<Cf32>> {
        if !self.wants_gpu(count) {
            return None;
        }
        let mut x = vec![[0f32; 2]; count * self.n];
        parallel_chunks(&mut x, self.n, 1, |first, part| {
            (first..).zip(part.chunks_exact_mut(self.n)).for_each(|(b, x)| fill(b, x));
        });
        // Cancelled: the caller asks too.
        self.on_gpu(&mut x, false).map(|_| x)
    }

    /// For each of `count` blocks: `fill` writes its samples, and what it wants to keep about
    /// them (it gets that of an earlier block); FFT; with `filter`, times its conjugate, and the
    /// inverse FFT, not scaled; and `take` adds the block to a result. Gives the results, each
    /// of some blocks, in order. The caller checks if it was cancelled.
    pub fn each<K: Default + Send + Sync, R: Send>(
        &self,
        count: usize,
        filter: Option<&[Cf32]>,
        fill: impl Fn(usize, &mut [Cf32], &mut K) + Sync,
        start: impl Fn() -> R + Sync,
        take: impl Fn(&mut R, usize, &[Cf32], &K) + Sync,
    ) -> Vec<R> {
        let n = self.n;
        let multiply = |x: &mut [Cf32]| {
            if let Some(h) = filter {
                x.iter_mut().zip(h).for_each(|(x, &h)| *x = mul_conj(*x, h));
            }
        };
        let per = (BATCH / n).clamp(1, count.max(1));
        if !self.wants_gpu(per) {
            let fft = Fft::get(n);
            return parallel_map(count, 1, |range| {
                let (mut x, mut keep, mut out) = (vec![[0f32; 2]; n], K::default(), start());
                for b in range {
                    if (self.cancelled)() {
                        break;
                    }
                    fill(b, &mut x, &mut keep);
                    fft.forward(&mut x);
                    if filter.is_some() {
                        multiply(&mut x);
                        inverse_fft(&fft, &mut x);
                    }
                    take(&mut out, b, &x, &keep);
                }
                out
            });
        }
        let mut x = vec![[0f32; 2]; per * n];
        let mut keep: Vec<K> = (0..per).map(|_| K::default()).collect();
        let mut out = Vec::new();
        for first in (0..count).step_by(per) {
            let now = per.min(count - first);
            let x = &mut x[..now * n];
            {
                let mut both: Vec<_> = x.chunks_exact_mut(n).zip(&mut keep).collect();
                parallel_chunks(&mut both, 1, 1, |b, part| {
                    (first + b..).zip(part).for_each(|(b, (x, keep))| fill(b, x, keep));
                });
            }
            if !self.blocks(x, false) {
                break;
            }
            if filter.is_some() {
                parallel_chunks(x, n, 1, |_, part| part.chunks_exact_mut(n).for_each(multiply));
                if !self.blocks(x, true) {
                    break;
                }
            }
            let x = &*x;
            out.extend(parallel_map(now, 1, |range| {
                let mut out = start();
                for b in range {
                    take(&mut out, first + b, &x[b * n..][..n], &keep[b]);
                }
                out
            }));
        }
        out
    }
}

/// The inverse FFT, not scaled.
pub(crate) fn inverse_fft(fft: &Fft, x: &mut [Cf32]) {
    x.iter_mut().for_each(|v| v[1] = -v[1]);
    fft.forward(x);
    x.iter_mut().for_each(|v| v[1] = -v[1]);
}
