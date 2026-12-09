//! Persistent CPU task scheduler for memory preparation and copy-back.
//! Callers help drain work and join their own batch before releasing mappings.
use std::any::Any;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

pub(super) type Job = Box<dyn FnOnce() + Send>;
type Panic = Box<dyn Any + Send + 'static>;

struct Completion {
    remaining: AtomicUsize,
    gate: Mutex<()>,
    done: Condvar,
    panic: Mutex<Option<Panic>>,
}
impl Completion {
    fn new(n: usize) -> Self {
        Self { remaining: AtomicUsize::new(n), gate: Mutex::new(()), done: Condvar::new(), panic: Mutex::new(None) }
    }
    fn run(&self, job: Job) {
        if let Err(payload) = catch_unwind(AssertUnwindSafe(job)) {
            let mut panic = self.panic.lock().unwrap_or_else(|e| e.into_inner());
            if panic.is_none() { *panic = Some(payload); }
        }
        // The final worker synchronizes with the waiter under the gate,
        // avoiding a lost notification between the predicate and sleep.
        if self.remaining.fetch_sub(1, Ordering::AcqRel) == 1 {
            let _gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
            self.done.notify_all();
        }
    }
    fn join(&self) {
        if self.remaining.load(Ordering::Acquire) != 0 {
            let mut gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
            let _noted = crate::stall::doing(crate::stall::Doing::WideWait, self.remaining.load(Ordering::Acquire) as u64);
            while self.remaining.load(Ordering::Acquire) != 0 {
                gate = self.done.wait(gate).unwrap_or_else(|e| e.into_inner());
            }
        }
        let panic = self.panic.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(payload) = panic { resume_unwind(payload); }
    }
}
struct Work { job: Job, completion: Arc<Completion>, id: u64 }
impl Work {
    fn run(self) {
        let _zone = larp_tracy::zone!("refresh job");
        self.completion.run(self.job);
    }
}
struct Batch { id: u64, completion: Arc<Completion>, jobs: VecDeque<Job> }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Priority { Submission, Landing }

// Prefer preparation of the next submission, but service landing work at
// least once per four submission jobs whenever both queues are nonempty.
const SUBMISSION_BURST: usize = 4;
#[derive(Default)]
struct Ready {
    submission: VecDeque<Batch>,
    landing: VecDeque<Batch>,
    burst: usize,
    pending: usize,
}
impl Ready {
    fn push(&mut self, priority: Priority, batch: Batch) {
        self.pending += batch.jobs.len();
        match priority {
            Priority::Submission => self.submission.push_back(batch),
            Priority::Landing => self.landing.push_back(batch),
        }
    }
    fn pop(&mut self) -> Option<Work> {
        let work = self.choose();
        if work.is_some() { self.pending -= 1; }
        work
    }
    fn choose(&mut self) -> Option<Work> {
        if self.burst >= SUBMISSION_BURST && let Some(work) = next_job(&mut self.landing) {
            self.burst = 0;
            return Some(work);
        }
        if let Some(work) = next_job(&mut self.submission) {
            self.burst = (self.burst + 1).min(SUBMISSION_BURST);
            return Some(work);
        }
        self.burst = 0;
        next_job(&mut self.landing)
    }
}
#[derive(Default)]
struct Workers { jobs: Mutex<Ready>, more: Condvar, started: AtomicUsize }

// The submitting caller helps execute work, so a batch needs at most
// pending - 1 additional workers. Large queues can wake the whole pool.
fn wake_count(pending: usize, workers: usize) -> usize {
    pending.saturating_sub(1).min(workers)
}

thread_local! {
    static WIDE_BEHIND: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
pub(crate) fn wide_behind() { WIDE_BEHIND.with(|b| b.set(true)); }
static WIDE_POOL: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
#[cfg(feature = "diagnostics")]
pub(crate) fn wide_stats() -> [u64; 7] {
    std::array::from_fn(|i| WIDE_POOL[i].swap(0, Ordering::Relaxed))
}

fn next_job(batches: &mut VecDeque<Batch>) -> Option<Work> {
    while let Some(batch) = batches.front_mut() {
        if let Some(job) = batch.jobs.pop_front() {
            let work = Work { job, completion: batch.completion.clone(), id: batch.id };
            if batch.jobs.is_empty() { batches.pop_front(); }
            return Some(work);
        }
        batches.pop_front();
    }
    None
}
fn configured_workers() -> usize {
    let default = std::thread::available_parallelism().map_or(4, |n| n.get() / 4).clamp(2, 6);
    std::env::var("LARP_WIDE_WORKERS").ok().and_then(|s| s.parse::<usize>().ok()).map_or(default, |n| n.min(16))
}
fn workers() -> &'static Workers {
    static WORKERS: OnceLock<Workers> = OnceLock::new();
    static STARTED: std::sync::Once = std::sync::Once::new();
    let pool = WORKERS.get_or_init(Workers::default);
    STARTED.call_once(|| {
        let n = configured_workers();
        let mut started = 0;
        for i in 0..n {
            match std::thread::Builder::new().name(format!("larp-wide-{i}")).spawn(move || {
                crate::host::frame_thread();
                loop {
                    let work = {
                        let mut jobs = pool.jobs.lock().unwrap_or_else(|e| e.into_inner());
                        let _noted = crate::stall::doing(crate::stall::Doing::Idle, 0);
                        loop {
                            if let Some(work) = jobs.pop() { break work; }
                            jobs = pool.more.wait(jobs).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    work.run();
                }
            }) {
                Ok(_) => started += 1,
                Err(error) => tracing::warn!(%error, worker=i, "CPU memory worker unavailable"),
            }
        }
        pool.started.store(started, Ordering::Release);
        tracing::info!(workers=started, requested=n, "CPU memory task pool ready");
    });
    pool
}
pub(super) fn wide(jobs: Vec<Job>) {
    let _zone = larp_tracy::zone!("refreshes spread over threads");
    if jobs.len() < 2 {
        for job in jobs { job(); }
        return;
    }
    static CALLS: AtomicU64 = AtomicU64::new(0);
    let id = CALLS.fetch_add(1, Ordering::Relaxed);
    let behind = WIDE_BEHIND.with(|b| b.get());
    let started = std::time::Instant::now();
    let pool = workers();
    let completion = Arc::new(Completion::new(jobs.len()));
    // Build the batch outside the shared queue lock; no per-job wrapper allocation.
    let batch = Batch { id, completion: completion.clone(), jobs: jobs.into() };
    let priority = if behind { Priority::Landing } else { Priority::Submission };
    let pending = {
        let mut ready = pool.jobs.lock().unwrap_or_else(|e| e.into_inner());
        ready.push(priority, batch);
        ready.pending
    };
    let started_workers = pool.started.load(Ordering::Acquire);
    let wakes = wake_count(pending, started_workers);
    if wakes > 0 && wakes == started_workers {
        pool.more.notify_all();
    } else {
        for _ in 0..wakes { pool.more.notify_one(); }
    }
    while completion.remaining.load(Ordering::Acquire) != 0 {
        let work = pool.jobs.lock().unwrap_or_else(|e| e.into_inner()).pop();
        let Some(work) = work else { break };
        if work.id != id { WIDE_POOL[6].fetch_add(1, Ordering::Relaxed); }
        work.run();
    }
    let ran = started.elapsed();
    completion.join();
    let at = if behind { 3 } else { 0 };
    WIDE_POOL[at].fetch_add(1, Ordering::Relaxed);
    WIDE_POOL[at + 1].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
    WIDE_POOL[at + 2].fetch_add(started.elapsed().saturating_sub(ran).as_micros() as u64, Ordering::Relaxed);
}
pub(crate) fn wide_run(jobs: Vec<Job>) { wide(jobs); }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adaptive_wake_reserves_caller_and_caps_fanout() {
        assert_eq!(wake_count(0, 8), 0);
        assert_eq!(wake_count(1, 8), 0);
        assert_eq!(wake_count(2, 8), 1);
        assert_eq!(wake_count(5, 8), 4);
        assert_eq!(wake_count(64, 8), 8);
        assert_eq!(wake_count(64, 0), 0);
    }

    #[test]
    fn priority_preserves_fifo_and_prevents_landing_starvation() {
        let batch = |id, n| Batch {
            id, completion: Arc::new(Completion::new(n)),
            jobs: (0..n).map(|_| Box::new(|| {}) as Job).collect(),
        };
        let mut ready = Ready::default();
        ready.push(Priority::Landing, batch(9, 3));
        ready.push(Priority::Submission, batch(1, 6));
        ready.push(Priority::Submission, batch(2, 4));
        let order: Vec<_> = std::iter::from_fn(|| ready.pop()).map(|w| w.id).collect();
        assert_eq!(order, [1,1,1,1,9,1,1,2,2,9,2,2,9]);
        assert_eq!(ready.pending, 0);
    }

    #[test]
    fn batches_complete_exactly_once_and_recover_from_panic() {
        let done = Arc::new(AtomicUsize::new(0));
        let result = catch_unwind(AssertUnwindSafe(|| {
            let jobs = (0..64).map(|i| {
                let done = done.clone();
                Box::new(move || {
                    done.fetch_add(1, Ordering::Relaxed);
                    if i == 19 { panic!("task failure"); }
                }) as Job
            }).collect();
            wide(jobs);
        }));
        assert!(result.is_err());
        assert_eq!(done.load(Ordering::Relaxed), 64);
        let jobs = (0..64).map(|_| {
            let done = done.clone();
            Box::new(move || { done.fetch_add(1, Ordering::Relaxed); }) as Job
        }).collect();
        wide(jobs);
        assert_eq!(done.load(Ordering::Relaxed), 128);
    }
    #[test]
    fn concurrent_batches_join_their_own_work() {
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    let done = Arc::new(AtomicUsize::new(0));
                    wide((0..128).map(|_| {
                        let done = done.clone();
                        Box::new(move || { done.fetch_add(1, Ordering::Relaxed); }) as Job
                    }).collect());
                    assert_eq!(done.load(Ordering::Relaxed), 128);
                });
            }
        });
    }
}
