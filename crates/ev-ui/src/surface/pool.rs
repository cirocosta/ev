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
//! - Queueing allocates nothing once the queue has grown to its working
//!   size: a job is a slot (reused through a free list) naming a token the
//!   job's [`Target`] resolves, and the heap holds plain entries. Chunks
//!   the UI thread no longer needs are queued for the workers to free, so
//!   the UI thread does not free what a worker built.
//! - Dropping the pool and every surface built on it stops and joins every
//!   worker. Queued jobs are dropped; a running job finishes first. A
//!   surface keeps the workers alive, so dropping the pool handle early
//!   does not strand its jobs.
//!
//! [`Pool::inline`] has no threads: the caller runs queued jobs with
//! [`Pool::run_pending`], in priority order, which makes scheduling tests
//! exact.
//!
//! Limits: a job that panics takes its worker down, and the pool runs on
//! with fewer workers.

use std::collections::BinaryHeap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use ev_draw::arena::Arena;
use ev_draw::atlas::Atlas;
use ev_draw::chunk::ChunkBuilder;
use ev_draw::text::Shaper;

use super::state::HeldBox;

/// What a job runs with: the worker's builder and the shared text and
/// drawing state.
pub(super) struct Worker<'a> {
    pub builder: &'a mut ChunkBuilder,
    pub shaper: &'a dyn Shaper,
    pub atlas: &'a Atlas,
    pub arena: &'a Arena,
    pub wake: &'a (dyn Fn() + Send + Sync),
}

/// Whoever owns the payload of queued jobs: a job is a `token` that the
/// target resolves when it runs, so a job needs no allocation of its own.
pub(super) trait Target: Send + Sync {
    /// Runs the job parked under `token`.
    fn run(&self, token: u32, worker: &mut Worker<'_>);
}

/// A job to queue.
pub(super) struct Submission {
    /// Lower runs first.
    pub prio: u32,
    pub target: Arc<dyn Target>,
    pub token: u32,
}

/// Names a queued job; stale once the job ran or left the queue.
pub(super) type Handle = u64;

/// The handle of a job that was not submitted yet.
pub(super) const NO_HANDLE: Handle = u64::MAX;

fn handle(slot: u32, generation: u32) -> Handle {
    (u64::from(generation) << 32) | u64::from(slot)
}

/// A queue slot: free, queued or cancelled.
struct Slot {
    generation: u32,
    cancelled: bool,
    job: Option<(Arc<dyn Target>, u32)>,
}

/// A heap entry; the slot holds the job.
#[derive(PartialEq, Eq)]
struct Entry {
    prio: u32,
    seq: u64,
    slot: u32,
}

impl PartialOrd for Entry {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Entry {
    // the heap pops its greatest entry, so the order is reversed
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (other.prio, other.seq).cmp(&(self.prio, self.seq))
    }
}

struct Queue {
    heap: BinaryHeap<Entry>,
    slots: Vec<Slot>,
    free: Vec<u32>,
    /// Cancelled jobs still in the heap.
    dead: usize,
    seq: u64,
    shutdown: bool,
    /// Chunks the UI thread is done with: workers free them.
    grave: Vec<HeldBox>,
}

impl Queue {
    fn new() -> Self {
        Self {
            heap: BinaryHeap::new(),
            slots: Vec::new(),
            free: Vec::new(),
            dead: 0,
            seq: 0,
            shutdown: false,
            // a sweep step retires about this many chunks: room for a few
            grave: Vec::with_capacity(4096),
        }
    }

    fn release(slots: &mut [Slot], free: &mut Vec<u32>, slot: u32) {
        let s = &mut slots[slot as usize];
        s.generation = s.generation.wrapping_add(1);
        s.cancelled = false;
        s.job = None;
        free.push(slot);
    }

    fn pop(&mut self) -> Option<(Arc<dyn Target>, u32)> {
        while let Some(entry) = self.heap.pop() {
            let slot = &mut self.slots[entry.slot as usize];
            if slot.cancelled {
                self.dead -= 1;
                Self::release(&mut self.slots, &mut self.free, entry.slot);
                continue;
            }
            let job = slot.job.take();
            Self::release(&mut self.slots, &mut self.free, entry.slot);
            return job;
        }
        None
    }

    /// Drops the cancelled entries from the heap.
    fn compact(&mut self) {
        let mut entries = std::mem::take(&mut self.heap).into_vec();
        let (slots, free) = (&mut self.slots, &mut self.free);
        entries.retain(|e| {
            if slots[e.slot as usize].cancelled {
                Self::release(slots, free, e.slot);
                false
            } else {
                true
            }
        });
        self.heap = BinaryHeap::from(entries);
        self.dead = 0;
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
    /// Queues `jobs`, leaving the vector empty with its capacity, appends
    /// their handles to `handles` in order, and hands `spent` chunks to
    /// the workers to free.
    pub fn submit(
        &self,
        jobs: &mut Vec<Submission>,
        handles: &mut Vec<Handle>,
        spent: &mut Vec<HeldBox>,
    ) {
        if jobs.is_empty() && spent.is_empty() {
            return;
        }
        let mut guard = locked(&self.queue);
        let q = &mut *guard;
        if q.dead > 64 && q.dead * 2 > q.heap.len() {
            q.compact();
        }
        q.grave.append(spent);
        let any = !jobs.is_empty();
        for job in jobs.drain(..) {
            q.seq += 1;
            let slots = &mut q.slots;
            let slot = q.free.pop().unwrap_or_else(|| {
                slots.push(Slot {
                    generation: 0,
                    cancelled: false,
                    job: None,
                });
                u32::try_from(slots.len() - 1).unwrap_or(u32::MAX)
            });
            let s = &mut q.slots[slot as usize];
            s.job = Some((job.target, job.token));
            handles.push(handle(slot, s.generation));
            q.heap.push(Entry {
                prio: job.prio,
                seq: q.seq,
                slot,
            });
        }
        drop(guard);
        if any {
            self.wake_workers.notify_all();
        } else {
            self.wake_workers.notify_one();
        }
    }

    /// Cancels a job that has not started. False when it already runs (or
    /// ran): its result will arrive.
    pub fn cancel(&self, handle: Handle) -> bool {
        if handle == NO_HANDLE {
            return false;
        }
        let mut q = locked(&self.queue);
        #[allow(clippy::cast_possible_truncation)] // the halves of the handle
        let (slot, generation) = (handle as u32, (handle >> 32) as u32);
        let Some(s) = q.slots.get_mut(slot as usize) else {
            return false;
        };
        if s.generation != generation || s.cancelled || s.job.is_none() {
            return false;
        }
        s.cancelled = true;
        s.job = None;
        q.dead += 1;
        true
    }

    fn run(&self, target: &dyn Target, token: u32, builder: &mut ChunkBuilder) {
        let mut worker = Worker {
            builder,
            shaper: &*self.shaper,
            atlas: &self.atlas,
            arena: &self.arena,
            wake: &*self.wake,
        };
        target.run(token, &mut worker);
    }

    fn work(&self) {
        let mut builder = ChunkBuilder::new();
        let mut spent: Vec<HeldBox> = Vec::with_capacity(64);
        loop {
            let job = {
                let mut q = locked(&self.queue);
                loop {
                    if q.shutdown {
                        return;
                    }
                    spent.append(&mut q.grave);
                    if let Some(job) = q.pop() {
                        break Some(job);
                    }
                    if !spent.is_empty() {
                        break None;
                    }
                    q = self
                        .wake_workers
                        .wait(q)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            };
            spent.clear();
            if let Some((target, token)) = job {
                self.run(&*target, token, &mut builder);
            }
        }
    }
}

/// Keeps the workers alive: the last clone to drop stops and joins them.
/// A surface holds one, so a pool whose handle was dropped (an
/// application's context that went out of scope) still serves the
/// surfaces built on it, instead of leaving their jobs to never run.
pub(super) struct Lifeline {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
}

impl Drop for Lifeline {
    fn drop(&mut self) {
        locked(&self.shared.queue).shutdown = true;
        self.shared.wake_workers.notify_all();
        for thread in self.threads.drain(..) {
            // a worker that panicked in a job has nothing more to say
            let _ = thread.join();
        }
    }
}

/// Worker threads shared by every surface of the process.
pub struct Pool {
    shared: Arc<Shared>,
    life: Arc<Lifeline>,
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
            queue: Mutex::new(Queue::new()),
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
        let life = Arc::new(Lifeline {
            shared: Arc::clone(&shared),
            threads,
        });
        Self { shared, life }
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
        locked(&self.shared.queue).grave.clear();
        while ran < max {
            let Some((target, token)) = locked(&self.shared.queue).pop() else {
                break;
            };
            self.shared
                .run(&*target, token, &mut locked(&self.shared.inline_builder));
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

    pub(super) fn life(&self) -> &Arc<Lifeline> {
        &self.life
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use ev_draw::arena::HeapBlocks;
    use ev_draw::text::FixedShaper;

    use super::*;

    fn parts() -> (Arc<dyn Shaper>, Atlas, Arena) {
        let arena = Arena::new(Arc::new(HeapBlocks::new()), 64);
        (Arc::new(FixedShaper), Atlas::default(), arena)
    }

    /// Records the tokens it ran.
    #[derive(Default)]
    struct Log(Mutex<Vec<u32>>);

    impl Target for Log {
        fn run(&self, token: u32, _: &mut Worker<'_>) {
            locked(&self.0).push(token);
        }
    }

    fn job(prio: u32, log: &Arc<Log>, token: u32) -> Submission {
        Submission {
            prio,
            target: Arc::clone(log) as Arc<dyn Target>,
            token,
        }
    }

    fn submit(pool: &Pool, mut jobs: Vec<Submission>) -> Vec<Handle> {
        let mut handles = Vec::new();
        pool.shared()
            .submit(&mut jobs, &mut handles, &mut Vec::new());
        assert!(jobs.is_empty());
        handles
    }

    #[test]
    fn inline_runs_in_priority_then_submission_order() {
        let (s, a, r) = parts();
        let pool = Pool::inline(s, a, r);
        let log = Arc::new(Log::default());
        let jobs = vec![
            job(5, &log, 1),
            job(1, &log, 2),
            job(5, &log, 3),
            job(0, &log, 4),
        ];
        submit(&pool, jobs);
        assert_eq!(pool.queued(), 4);
        assert_eq!(pool.run_pending(3), 3);
        assert_eq!(*locked(&log.0), vec![4, 2, 1]);
        assert_eq!(pool.run_pending(10), 1);
        assert_eq!(*locked(&log.0), vec![4, 2, 1, 3]);
    }

    #[test]
    fn a_cancelled_job_never_runs_and_a_job_that_ran_cannot_be_cancelled() {
        let (s, a, r) = parts();
        let pool = Pool::inline(s, a, r);
        let log = Arc::new(Log::default());
        let handles = submit(&pool, vec![job(0, &log, 1), job(1, &log, 2)]);
        assert!(pool.shared().cancel(handles[1]));
        assert!(!pool.shared().cancel(handles[1]), "once is enough");
        assert_eq!(pool.queued(), 1);
        assert_eq!(pool.run_pending(10), 1);
        assert_eq!(*locked(&log.0), vec![1]);
        assert!(!pool.shared().cancel(handles[0]), "it already ran");
        assert!(!pool.shared().cancel(NO_HANDLE));
    }

    #[test]
    fn a_stale_handle_does_not_cancel_the_job_that_reuses_its_slot() {
        let (s, a, r) = parts();
        let pool = Pool::inline(s, a, r);
        let log = Arc::new(Log::default());
        let old = submit(&pool, vec![job(0, &log, 1)])[0];
        assert_eq!(pool.run_pending(10), 1);
        let new = submit(&pool, vec![job(0, &log, 2)])[0];
        assert_ne!(old, new);
        assert!(!pool.shared().cancel(old));
        assert_eq!(pool.queued(), 1);
        assert!(pool.shared().cancel(new));
    }

    #[test]
    fn cancelled_jobs_do_not_pile_up_in_the_heap() {
        let (s, a, r) = parts();
        let pool = Pool::inline(s, a, r);
        let log = Arc::new(Log::default());
        for round in 0..200 {
            let jobs: Vec<Submission> = (0..10).map(|i| job(i, &log, round)).collect();
            for h in submit(&pool, jobs) {
                assert!(pool.shared().cancel(h));
            }
        }
        assert_eq!(pool.queued(), 0);
        assert!(locked(&pool.shared().queue).heap.len() < 200);
        // the slots are reused: the table stays near the heap's size
        assert!(locked(&pool.shared().queue).slots.len() < 200);
    }

    /// Counts runs and wakes.
    struct Count(Arc<AtomicUsize>);

    impl Target for Count {
        fn run(&self, _: u32, w: &mut Worker<'_>) {
            (w.wake)();
            self.0.fetch_add(1, Ordering::SeqCst);
        }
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
        let target: Arc<dyn Target> = Arc::new(Count(Arc::clone(&done)));
        let jobs: Vec<Submission> = (0..50)
            .map(|i| Submission {
                prio: i,
                target: Arc::clone(&target),
                token: i,
            })
            .collect();
        submit(&pool, jobs);
        let deadline = Instant::now() + Duration::from_secs(5);
        while done.load(Ordering::SeqCst) < 50 {
            assert!(Instant::now() < deadline, "workers stalled");
            std::thread::yield_now();
        }
        drop(pool);
        assert_eq!(woken.load(Ordering::SeqCst), 50);
    }
}
