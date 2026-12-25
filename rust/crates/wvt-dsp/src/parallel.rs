//! Work split over the CPU threads, in the same parts as the C++ `parallelFor`.
use std::ops::Range;
use std::thread;

fn threads(n: usize, min_chunk: usize) -> usize {
    let hw = thread::available_parallelism().map_or(1, |v| v.get()).min(16);
    hw.min(n / min_chunk.max(1)).max(1)
}

/// Calls `f` with parts of `0..n`, at the same time, each at least
/// `min_chunk` long (`usize::MAX`: all on this thread).
pub fn parallel_for(n: usize, min_chunk: usize, f: impl Fn(Range<usize>) + Sync) {
    parallel_map(n, min_chunk, f);
}

/// `parallel_for` that returns the result of each part, in order.
pub fn parallel_map<R: Send>(n: usize, min_chunk: usize, f: impl Fn(Range<usize>) -> R + Sync) -> Vec<R> {
    if n == 0 {
        return Vec::new();
    }
    let t = threads(n, min_chunk);
    if t == 1 {
        return vec![f(0..n)];
    }
    let f = &f;
    thread::scope(|s| {
        let others: Vec<_> = (1..t).map(|i| s.spawn(move || f(n * i / t..n * (i + 1) / t))).collect();
        let mut out = vec![f(0..n / t)];
        out.extend(others.into_iter().map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e))));
        out
    })
}

/// Splits `data` into items of `item` values and calls `f(first item, items)`
/// with parts of it, at the same time, each at least `min_chunk` items.
pub fn parallel_chunks<T: Send>(data: &mut [T], item: usize, min_chunk: usize, f: impl Fn(usize, &mut [T]) + Sync) {
    let n = data.len().div_ceil(item);
    if n == 0 {
        return;
    }
    let t = threads(n, min_chunk);
    if t == 1 {
        return f(0, data);
    }
    let f = &f;
    thread::scope(|s| {
        let (first, mut rest) = data.split_at_mut(n / t * item);
        for i in 1..t {
            let (a, b) = (n * i / t, n * (i + 1) / t);
            let (part, tail) = rest.split_at_mut(((b - a) * item).min(rest.len()));
            rest = tail;
            s.spawn(move || f(a, part));
        }
        f(0, first);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    #[test]
    fn every_index_once() {
        for n in [0, 1, 2, 7, 100, 1001] {
            for min in [1, 4, 300, usize::MAX] {
                let sum = AtomicUsize::new(0);
                parallel_for(n, min, |r| {
                    sum.fetch_add(r.map(|i| i + 1).sum(), Relaxed);
                });
                assert_eq!(sum.into_inner(), n * (n + 1) / 2);
                let mut v = vec![0usize; n];
                parallel_chunks(&mut v, 3, min, |first, part| {
                    for (i, x) in part.iter_mut().enumerate() {
                        *x += first * 3 + i;
                    }
                });
                assert!(v.iter().enumerate().all(|(i, &x)| i == x));
                let parts = parallel_map(n, min, |r| r.collect::<Vec<_>>());
                assert!(parts.concat().into_iter().eq(0..n));
            }
        }
    }
}
