//! The prepare pool: worker threads shared by every surface of the
//! process, fed from one priority queue (lowest priority number first, then
//! first submitted).
//!
//! Contract:
//!
//! - A worker holds the queue lock only to pop a job, never while running
//!   it. Workers block on a condition variable when the queue is empty;
//!   nothing spins.
//! - A queued job can be cancelled; a cancelled job never runs. Cancelled
//!   jobs leave the heap when they reach the top or when they outnumber
//!   the live ones, so the heap stays within twice the live jobs.
//! - Each worker owns one reusable [`ChunkBuilder`].
//! - Dropping the pool stops and joins every worker. Queued jobs are
//!   dropped; a running job finishes first.
//!
//! [`Pool::inline`] has no threads: the caller runs queued jobs with
//! [`Pool::run_pending`], in priority order, which makes scheduling tests
//! exact.
//!
//! Limits: a job that panics takes its worker down, and the pool runs on
//! with fewer workers.

use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use ev_draw::arena::Arena;
use ev_draw::atlas::Atlas;
use ev_draw::chunk::ChunkBuilder;
use ev_draw::text::Shaper;

/// A job waits in the queue.
pub(super) const QUEUED: u8 = 0;
/// A worker took the job.
pub(super) const RUNNING: u8 = 1;
/// The job was cancelled before it ran.
pub(super) const CANCELLED: u8 = 2;

/// What a job runs with: the worker's builder and the shared text and
/// drawing state.
pub(super) struct Worker<'a> {
    pub builder: &'a mut ChunkBuilder,
    pub shaper: &'a dyn Shaper,
    pub atlas: &'a Atlas,
    pub arena: &'a Arena,
    pub wake: &'a (dyn Fn() + Send + Sync),
}

pub(super) type Task = Box<dyn FnOnce(&mut Worker<'_>) + Send>;

/// One unit of work.
pub(super) struct Job {
    /// Lower runs first.
    pub prio: u32,
    pub state: Arc<AtomicU8>,
    pub task: Task,
    seq: u64,
}

impl Job {
    pub fn new(prio: u32, state: Arc<AtomicU8>, task: Task) -> Self {
        Self {
            prio,
            state,
            task,
            seq: 0,
        }
    }
}

impl PartialEq for Job {
    fn eq(&self, other: &Self) -> bool {
        (self.prio, self.seq) == (other.prio, other.seq)
    }
}

impl Eq for Job {}

impl PartialOrd for Job {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Job {
    // the heap pops its greatest job, so the order is reversed
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (other.prio, other.seq).cmp(&(self.prio, self.seq))
    }
}

#[derive(Default)]
struct Queue {
    heap: BinaryHeap<Job>,
    /// Cancelled jobs still in the heap.
    dead: usize,
    seq: u64,
    shutdown: bool,
}

impl Queue {
    fn pop(&mut self) -> Option<Job> {
        while let Some(job) = self.heap.pop() {
            if job.state.load(Ordering::Acquire) == CANCELLED {
                self.dead -= 1;
                continue;
            }
            job.state.store(RUNNING, Ordering::Release);
            return Some(job);
        }
        None
    }
}

pub(super) struct Shared {
    queue: Mutex<Queue>,
    wake_workers: Condvar,
    pub shaper: Arc<dyn Shaper>,
    pub atlas: Atlas,
    pub arena: Arena,
    pub wake: Arc<dyn Fn() + Send + Sync>,
    inline_builder: Mutex<ChunkBuilder>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    /// Queues `jobs`, leaving the vector empty with its capacity.
    pub fn submit(&self, jobs: &mut Vec<Job>) {
        if jobs.is_empty() {
            return;
        }
        let mut q = locked(&self.queue);
        if q.dead > 64 && q.dead * 2 > q.heap.len() {
            q.heap
                .retain(|j| j.state.load(Ordering::Acquire) != CANCELLED);
            q.dead = 0;
        }
        for mut job in jobs.drain(..) {
            q.seq += 1;
            job.seq = q.seq;
            q.heap.push(job);
        }
        drop(q);
        self.wake_workers.notify_all();
    }

    /// Cancels a job that has not started. False when it already runs (or
    /// ran): its result will arrive.
    pub fn cancel(&self, state: &AtomicU8) -> bool {
        let mut q = locked(&self.queue);
        if state.load(Ordering::Acquire) != QUEUED {
            return false;
        }
        state.store(CANCELLED, Ordering::Release);
        q.dead += 1;
        true
    }

    fn run(&self, job: Job, builder: &mut ChunkBuilder) {
        let mut worker = Worker {
            builder,
            shaper: &*self.shaper,
            atlas: &self.atlas,
            arena: &self.arena,
            wake: &*self.wake,
        };
        (job.task)(&mut worker);
    }

    fn work(&self) {
        let mut builder = ChunkBuilder::new();
        loop {
            let job = {
                let mut q = locked(&self.queue);
                loop {
                    if q.shutdown {
                        return;
                    }
                    if let Some(job) = q.pop() {
                        break job;
                    }
                    q = self
                        .wake_workers
                        .wait(q)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            };
            self.run(job, &mut builder);
        }
    }
}

/// Worker threads shared by every surface of the process.
pub struct Pool {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl Pool {
    /// Starts `threads` workers. `wake` tells the UI thread that results
    /// are ready; it is called only when a surface's result queue was empty,
    /// so a burst of results wakes once.
    pub fn new(
        threads: usize,
        shaper: Arc<dyn Shaper>,
        atlas: Atlas,
        arena: Arena,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue::default()),
            wake_workers: Condvar::new(),
            shaper,
            atlas,
            arena,
            wake,
            inline_builder: Mutex::new(ChunkBuilder::new()),
        });
        let threads = (0..threads)
            .map(|_| {
                let shared = Arc::clone(&shared);
                std::thread::spawn(move || shared.work())
            })
            .collect();
        Self { shared, threads }
    }

    /// A pool without threads: queued jobs run when the caller calls
    /// [`Pool::run_pending`].
    pub fn inline(shaper: Arc<dyn Shaper>, atlas: Atlas, arena: Arena) -> Self {
        Self::new(0, shaper, atlas, arena, Arc::new(|| {}))
    }

    /// Runs up to `max` queued jobs on the calling thread, in priority
    /// order, and returns how many ran.
    pub fn run_pending(&self, max: usize) -> usize {
        let mut ran = 0;
        while ran < max {
            let Some(job) = locked(&self.shared.queue).pop() else {
                break;
            };
            self.shared
                .run(job, &mut locked(&self.shared.inline_builder));
            ran += 1;
        }
        ran
    }

    /// Jobs waiting to run, not counting cancelled ones.
    pub fn queued(&self) -> usize {
        let q = locked(&self.shared.queue);
        q.heap.len() - q.dead
    }

    pub(super) fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        locked(&self.shared.queue).shutdown = true;
        self.shared.wake_workers.notify_all();
        for thread in self.threads.drain(..) {
            // a worker that panicked in a job has nothing more to say
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    use ev_draw::arena::HeapBlocks;
    use ev_draw::text::FixedShaper;

    use super::*;

    fn parts() -> (Arc<dyn Shaper>, Atlas, Arena) {
        let arena = Arena::new(Arc::new(HeapBlocks::new()), 64);
        (Arc::new(FixedShaper), Atlas::default(), arena)
    }

    fn job(prio: u32, log: &Arc<Mutex<Vec<u32>>>, tag: u32) -> Job {
        let log = Arc::clone(log);
        Job::new(
            prio,
            Arc::new(AtomicU8::new(QUEUED)),
            Box::new(move |_| locked(&log).push(tag)),
        )
    }

    #[test]
    fn inline_runs_in_priority_then_submission_order() {
        let (s, a, r) = parts();
        let pool = Pool::inline(s, a, r);
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut jobs = vec![
            job(5, &log, 1),
            job(1, &log, 2),
            job(5, &log, 3),
            job(0, &log, 4),
        ];
        pool.shared().submit(&mut jobs);
        assert!(jobs.is_empty());
        assert_eq!(pool.queued(), 4);
        assert_eq!(pool.run_pending(3), 3);
        assert_eq!(*locked(&log), vec![4, 2, 1]);
        assert_eq!(pool.run_pending(10), 1);
        assert_eq!(*locked(&log), vec![4, 2, 1, 3]);
    }

    #[test]
    fn a_cancelled_job_never_runs_and_a_running_one_cannot_be_cancelled() {
        let (s, a, r) = parts();
        let pool = Pool::inline(s, a, r);
        let log = Arc::new(Mutex::new(Vec::new()));
        let (first, second) = (job(0, &log, 1), job(1, &log, 2));
        let (s1, s2) = (Arc::clone(&first.state), Arc::clone(&second.state));
        pool.shared().submit(&mut vec![first, second]);
        assert!(pool.shared().cancel(&s2));
        assert_eq!(pool.queued(), 1);
        assert_eq!(pool.run_pending(10), 1);
        assert_eq!(*locked(&log), vec![1]);
        assert!(!pool.shared().cancel(&s1), "it already ran");
    }

    #[test]
    fn cancelled_jobs_do_not_pile_up_in_the_heap() {
        let (s, a, r) = parts();
        let pool = Pool::inline(s, a, r);
        let log = Arc::new(Mutex::new(Vec::new()));
        for round in 0..200 {
            let jobs: Vec<Job> = (0..10).map(|i| job(i, &log, round)).collect();
            let states: Vec<_> = jobs.iter().map(|j| Arc::clone(&j.state)).collect();
            pool.shared().submit(&mut { jobs });
            for s in &states {
                assert!(pool.shared().cancel(s));
            }
        }
        assert_eq!(pool.queued(), 0);
        assert!(locked(&pool.shared().queue).heap.len() < 200);
    }

    #[test]
    fn workers_run_jobs_and_join_on_drop() {
        let (s, a, r) = parts();
        let woken = Arc::new(AtomicUsize::new(0));
        let wake = {
            let woken = Arc::clone(&woken);
            Arc::new(move || {
                woken.fetch_add(1, Ordering::SeqCst);
            })
        };
        let pool = Pool::new(3, s, a, r, wake);
        let done = Arc::new(AtomicUsize::new(0));
        let mut jobs: Vec<Job> = (0..50)
            .map(|i| {
                let done = Arc::clone(&done);
                Job::new(
                    i,
                    Arc::new(AtomicU8::new(QUEUED)),
                    Box::new(move |w| {
                        (w.wake)();
                        done.fetch_add(1, Ordering::SeqCst);
                    }),
                )
            })
            .collect();
        pool.shared().submit(&mut jobs);
        let deadline = Instant::now() + Duration::from_secs(5);
        while done.load(Ordering::SeqCst) < 50 {
            assert!(Instant::now() < deadline, "workers stalled");
            std::thread::yield_now();
        }
        drop(pool);
        assert_eq!(woken.load(Ordering::SeqCst), 50);
    }
}
