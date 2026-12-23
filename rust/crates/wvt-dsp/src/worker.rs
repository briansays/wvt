//! Background processing: each kind of computation runs on its own thread, and
//! the latest request wins. A newer request cancels the one in flight, so the
//! UI stays responsive while the user drags or zooms.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use wvt_common::log_debug;
use wvt_common::progress::Progress;

use crate::engine::CancelFn;

struct State<Req, Res> {
    pending: Option<Req>,
    last: Option<Req>,
    result: Option<Res>,
}

struct Shared<Req, Res> {
    state: Mutex<State<Req, Res>>,
    wake: Condvar,
    gen: AtomicU64,
    busy: AtomicBool,
    quit: AtomicBool,
    progress: Progress,
}

impl<Req, Res> Shared<Req, Res> {
    fn lock(&self) -> MutexGuard<'_, State<Req, Res>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct Worker<Req, Res> {
    shared: Arc<Shared<Req, Res>>,
    thread: Option<JoinHandle<()>>,
}

impl<Req: Clone + PartialEq + Send + 'static, Res: Send + 'static> Worker<Req, Res> {
    /// `job` returns `None` when it was cancelled; it may ignore the progress.
    /// `on_done` runs on the worker's thread after each job. `name` tags the log
    /// lines of slow jobs.
    pub fn new(
        name: &'static str,
        job: impl Fn(&Req, CancelFn, &Progress) -> Option<Res> + Send + 'static,
        on_done: impl Fn() + Send + 'static,
    ) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State { pending: None, last: None, result: None }),
            wake: Condvar::new(),
            gen: AtomicU64::new(0),
            busy: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            progress: Progress::default(),
        });
        let sh = shared.clone();
        let thread = std::thread::spawn(move || {
            while let Some((req, gen)) = sh.next() {
                sh.run(name, &req, gen, &job);
                on_done();
            }
        });
        Worker { shared, thread: Some(thread) }
    }
    /// Submits a request, unless it equals the last one submitted.
    pub fn submit(&self, r: &Req) {
        let mut s = self.shared.lock();
        if s.last.as_ref() == Some(r) {
            return;
        }
        s.last = Some(r.clone());
        s.pending = Some(r.clone());
        // From now on, not when the thread wakes: nobody may take the old result for the new one.
        if !self.shared.busy.swap(true, SeqCst) {
            self.shared.progress.reset(0);
        }
        self.shared.gen.fetch_add(1, SeqCst);
        self.shared.wake.notify_all();
    }
    /// The next request runs also when it equals the last one.
    pub fn invalidate(&self) {
        self.shared.lock().last = None;
    }
    /// A result that is new since the last call.
    pub fn take(&self) -> Option<Res> {
        self.shared.lock().result.take()
    }
    pub fn busy(&self) -> bool {
        self.shared.busy.load(SeqCst)
    }
    /// How far the running job is: 0 to 1, or `None` (idle, or not known).
    pub fn progress(&self) -> Option<f32> {
        if self.busy() {
            self.shared.progress.fraction()
        } else {
            None
        }
    }
}

impl<Req: Send, Res: Send> Shared<Req, Res> {
    /// Waits for a request. `None`: quit.
    fn next(&self) -> Option<(Req, u64)> {
        let mut s = self.lock();
        loop {
            if self.quit.load(SeqCst) {
                return None;
            }
            if let Some(r) = s.pending.take() {
                self.busy.store(true, SeqCst);
                return Some((r, self.gen.load(SeqCst)));
            }
            s = self.wake.wait(s).unwrap_or_else(PoisonError::into_inner);
        }
    }
    fn run(&self, name: &str, req: &Req, gen: u64, job: impl Fn(&Req, CancelFn, &Progress) -> Option<Res>) {
        // A superseded job keeps running for a short time, so that continuous
        // dragging still gives new images.
        const GRACE: Duration = Duration::from_millis(150);
        let start = Instant::now();
        let cancelled = || self.quit.load(SeqCst) || (self.gen.load(SeqCst) != gen && start.elapsed() > GRACE);
        self.progress.reset(0);
        let res = job(req, &cancelled, &self.progress);
        let secs = start.elapsed().as_secs_f64();
        // Only slow jobs: logging every recompute while panning would flood the file.
        if secs >= 0.25 {
            let end = if res.is_some() { "" } else { " (cancelled)" };
            log_debug!("engine", "{name} job took {:.0} ms{end}", secs * 1e3);
        }
        let mut s = self.lock();
        if res.is_some() {
            s.result = res;
        }
        self.busy.store(s.pending.is_some(), SeqCst);
    }
}

impl<Req, Res> Drop for Worker<Req, Res> {
    fn drop(&mut self) {
        {
            let _state = self.shared.lock();
            self.shared.quit.store(true, SeqCst);
        }
        self.shared.wake.notify_all();
        if let Some(t) = self.thread.take() {
            // A panic of the job was already reported on its thread.
            let _ = t.join();
        }
    }
}
