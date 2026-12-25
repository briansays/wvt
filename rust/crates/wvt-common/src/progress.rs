//! How far a background job is (issue #75), for the status bar. The job sets
//! the total and adds the work done, from any thread; the UI reads `fraction`.
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};

#[derive(Debug, Default)]
pub struct Progress {
    done: AtomicI64,
    total: AtomicI64,
}

impl Progress {
    pub fn reset(&self, total: i64) {
        self.done.store(0, Relaxed);
        self.total.store(total, Relaxed);
    }
    pub fn add(&self, n: i64) {
        self.done.fetch_add(n, Relaxed);
    }
    pub fn done(&self) -> i64 {
        self.done.load(Relaxed)
    }
    /// Puts the work done back to `n` (a step that failed and runs again).
    pub fn set_done(&self, n: i64) {
        self.done.store(n, Relaxed);
    }
    /// 0 to 1, or `None` while the job has not said how much work it has.
    pub fn fraction(&self) -> Option<f32> {
        let total = self.total.load(Relaxed);
        (total > 0).then(|| (self.done.load(Relaxed) as f32 / total as f32).clamp(0.0, 1.0))
    }
}

#[cfg(test)]
#[test]
fn fractions() {
    let p = Progress::default();
    assert_eq!(p.fraction(), None);
    p.reset(4);
    p.add(1);
    assert_eq!(p.fraction(), Some(0.25));
    p.add(9);
    assert_eq!(p.fraction(), Some(1.0));
    p.set_done(2);
    assert_eq!((p.done(), p.fraction()), (2, Some(0.5)));
}
