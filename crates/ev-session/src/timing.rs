//! Always-on duration histograms: journal syncs, and the time threads
//! block on a contended lock taken through the crate's `lock` helper,
//! including each session's own, read through `GET /v1/server/timing`.
//! The same route splits each turn thread's time into `Regime`s; the
//! model regime covers provider calls and the hosted Claude Code
//! runtime's run. It also serves each session's subscriber counts.
//!
//! A record costs two relaxed atomic adds. A sync adds one clock pair
//! around the fsync. An uncontended lock reads no clock; only a lock that
//! would block does. Not counted: a condvar's re-acquire inside
//! `wait_timeout` does not go through `lock`, and syncs made outside the
//! journal code, such as blobs and stores, do not pass the journal's
//! `sync`.
use ev_protocol::timing::{Fanout as FanoutWire, Histogram as Wire, Regimes, Timing};
use std::cell::RefCell;
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

const BUCKETS: usize = 24;

/// Durations counted in buckets that double from 1 us: bucket 0 is below
/// 2^10 ns, bucket i is [2^(9+i), 2^(10+i)) ns, and the last is 2^32 ns
/// (about 4.3 s) and above. Aligned like the perf harness's `Shard`, so
/// two histograms never share a cache line.
#[repr(align(128))]
pub(crate) struct Histogram {
    counts: [AtomicU64; BUCKETS],
    sum_ns: AtomicU64,
}

impl Histogram {
    // const for the statics; a Default would add nothing
    #[allow(clippy::new_without_default)]
    pub(crate) const fn new() -> Self {
        Self {
            counts: [const { AtomicU64::new(0) }; BUCKETS],
            sum_ns: AtomicU64::new(0),
        }
    }

    pub(crate) fn record(&self, elapsed: Duration) {
        let ns = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
        // ilog2 of 1024 is 10, so bucket 1 starts there
        let bucket = usize::try_from(ns.checked_ilog2().unwrap_or(0).saturating_sub(9))
            .map_or(BUCKETS - 1, |b| b.min(BUCKETS - 1));
        self.counts[bucket].fetch_add(1, Relaxed);
        self.sum_ns.fetch_add(ns, Relaxed);
    }

    /// Records so far, without allocating.
    #[cfg(feature = "perf")]
    pub(crate) fn count(&self) -> u64 {
        self.counts.iter().map(|c| c.load(Relaxed)).sum()
    }

    fn read(&self) -> Wire {
        let counts: Vec<u64> = self.counts.iter().map(|c| c.load(Relaxed)).collect();
        Wire {
            upper_ns: (10..=32).map(|bits| 1_u64 << bits).collect(),
            count: counts.iter().sum(),
            counts,
            sum_ns: self.sum_ns.load(Relaxed),
        }
    }
}

/// Every journal sync.
pub(crate) static SYNC: Histogram = Histogram::new();
/// Contended waits in `lock`.
pub(crate) static LOCK_WAIT: Histogram = Histogram::new();

/// What a turn thread spends its time on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Regime {
    Other,
    Model,
    Tools,
    Human,
    Journal,
    Lock,
}

/// One session's turn-thread nanoseconds by regime. Only totals live
/// here; the moving state belongs to the thread's `Clock`.
#[derive(Default)]
pub(crate) struct Slots {
    ns: [AtomicU64; 6],
}

impl Slots {
    pub(crate) fn read(&self) -> Regimes {
        let ns = |regime: Regime| self.ns[regime as usize].load(Relaxed);
        Regimes {
            other_ns: ns(Regime::Other),
            model_ns: ns(Regime::Model),
            tools_ns: ns(Regime::Tools),
            human_ns: ns(Regime::Human),
            journal_ns: ns(Regime::Journal),
            lock_ns: ns(Regime::Lock),
        }
    }
}

/// Every session's slots added together.
static TOTAL: Slots = Slots {
    ns: [const { AtomicU64::new(0) }; 6],
};

fn charge(slots: &Slots, regime: Regime, elapsed: Duration) {
    let ns = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
    slots.ns[regime as usize].fetch_add(ns, Relaxed);
    TOTAL.ns[regime as usize].fetch_add(ns, Relaxed);
}

/// A turn thread's clock: the slots it charges, its current regime and
/// when it last switched.
struct Clock {
    slots: Arc<Slots>,
    regime: Regime,
    since: Instant,
}

impl Clock {
    /// Charge the time since the last switch to the current regime, make
    /// `to` current, and return the one it replaces.
    fn switch(&mut self, to: Regime) -> Regime {
        let now = Instant::now();
        charge(&self.slots, self.regime, now - self.since);
        self.since = now;
        std::mem::replace(&mut self.regime, to)
    }
}

thread_local! {
    static CLOCK: RefCell<Option<Clock>> = const { RefCell::new(None) };
}

/// Guards belong to the thread that made them.
type NotSend = PhantomData<*const ()>;

/// A clock on this thread, until dropped. Other regime time on the thread
/// is charged to `slots`.
pub(crate) struct Installed(NotSend);

pub(crate) fn install(slots: Arc<Slots>) -> Installed {
    let clock = Clock {
        slots,
        regime: Regime::Other,
        since: Instant::now(),
    };
    let _ = CLOCK.try_with(|cell| *cell.borrow_mut() = Some(clock));
    Installed(PhantomData)
}

impl Drop for Installed {
    fn drop(&mut self) {
        // try_with: a lock taken while the thread's locals are torn down
        // must not panic.
        let _ = CLOCK.try_with(|cell| {
            if let Some(mut clock) = cell.borrow_mut().take() {
                clock.switch(Regime::Other);
            }
        });
    }
}

/// Time on this thread goes to a regime until dropped, then to the one
/// before it. Does nothing on a thread without a clock.
pub(crate) struct Entered(Option<Regime>, NotSend);

pub(crate) fn enter(regime: Regime) -> Entered {
    let previous = CLOCK
        .try_with(|cell| cell.borrow_mut().as_mut().map(|clock| clock.switch(regime)))
        .ok()
        .flatten();
    Entered(previous, PhantomData)
}

impl Drop for Entered {
    fn drop(&mut self) {
        if let Some(previous) = self.0 {
            let _ = CLOCK.try_with(|cell| {
                if let Some(clock) = cell.borrow_mut().as_mut() {
                    clock.switch(previous);
                }
            });
        }
    }
}

/// One session's subscriber counts. The session's lock serializes the
/// writes of `sent`, `dropped` and `removed`, so `bump` adds with a plain
/// load and store, without a locked instruction; a reader without the
/// lock still sees each value whole. Stream tasks write `streams` from
/// their own threads.
#[repr(align(128))]
#[derive(Default)]
pub(crate) struct Fanout {
    pub(crate) sent: AtomicU64,
    pub(crate) dropped: AtomicU64,
    pub(crate) removed: AtomicU64,
    /// Frames published to at least one subscriber. A subscription's own
    /// frames sent follow from it: those published while it was
    /// subscribed, less those its queue dropped. Stored with `Release`
    /// after each frame's other counts, so a reader that loads it first
    /// sees no count ahead of it.
    pub(crate) published: AtomicU64,
    /// On a line of its own, so a stream's read of `deepest` after each
    /// frame does not take the line the publisher writes.
    pub(crate) streams: Streams,
}

#[repr(align(128))]
#[derive(Default)]
pub(crate) struct Streams {
    pub(crate) reattached: AtomicU64,
    pub(crate) deepest: AtomicU64,
}

/// Raise `counter` to `value`, with a read of the shared line and a write
/// only for a new maximum.
pub(crate) fn raise(counter: &AtomicU64, value: u64) {
    if value > counter.load(Relaxed) {
        counter.fetch_max(value, Relaxed);
    }
}

/// Add `n` to a counter that one thread at a time writes.
pub(crate) fn bump(counter: &AtomicU64, n: u64) {
    counter.store(counter.load(Relaxed).wrapping_add(n), Relaxed);
}

impl Fanout {
    const fn new() -> Self {
        Self {
            sent: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            removed: AtomicU64::new(0),
            published: AtomicU64::new(0),
            streams: Streams {
                reattached: AtomicU64::new(0),
                deepest: AtomicU64::new(0),
            },
        }
    }

    /// Note a queue that held `depth` frames.
    pub(crate) fn deepest(&self, depth: u64) {
        raise(&self.streams.deepest, depth);
    }

    pub(crate) fn read(&self) -> FanoutWire {
        FanoutWire {
            sent: self.sent.load(Relaxed),
            dropped: self.dropped.load(Relaxed),
            removed: self.removed.load(Relaxed),
            reattached: self.streams.reattached.load(Relaxed),
            deepest: self.streams.deepest.load(Relaxed),
        }
    }
}

/// The counts of sessions that have gone.
static GONE: Fanout = Fanout::new();
/// Every session's counters still held by the session or a subscription.
static LIVE: std::sync::Mutex<Vec<Arc<Fanout>>> = std::sync::Mutex::new(Vec::new());

/// Keeps a session's counters in the process total while it lives, which
/// lasts until the session and its subscriptions have all gone, even out
/// of the manager. Then they move to `GONE` under the lock the total is
/// read under, so no read sees them twice or not at all. A shared total
/// written for every frame instead would move its cache line between the
/// sessions' threads.
pub(crate) struct Counted(Arc<Fanout>);

impl Counted {
    pub(crate) fn new(fanout: Arc<Fanout>) -> Self {
        crate::lock(&LIVE).push(fanout.clone());
        Self(fanout)
    }

    pub(crate) fn fanout(&self) -> &Fanout {
        &self.0
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        let mut live = crate::lock(&LIVE);
        if let Some(at) = live.iter().position(|kept| Arc::ptr_eq(kept, &self.0)) {
            live.swap_remove(at);
        }
        let gone = self.0.read();
        GONE.sent.fetch_add(gone.sent, Relaxed);
        GONE.dropped.fetch_add(gone.dropped, Relaxed);
        GONE.removed.fetch_add(gone.removed, Relaxed);
        GONE.streams.reattached.fetch_add(gone.reattached, Relaxed);
        GONE.deepest(gone.deepest);
    }
}

/// The process total: sessions that have gone, and those still held.
fn total() -> FanoutWire {
    let live = crate::lock(&LIVE);
    let mut total = GONE.read();
    for fanout in live.iter() {
        add(&mut total, &fanout.read());
    }
    total
}

/// Add `one` session's counts to `total`.
fn add(total: &mut FanoutWire, one: &FanoutWire) {
    total.sent = total.sent.wrapping_add(one.sent);
    total.dropped = total.dropped.wrapping_add(one.dropped);
    total.removed = total.removed.wrapping_add(one.removed);
    total.reattached = total.reattached.wrapping_add(one.reattached);
    total.deepest = total.deepest.max(one.deepest);
}

/// The histograms and process totals; the manager adds its sessions.
pub(crate) fn snapshot() -> Timing {
    Timing {
        journal_sync: SYNC.read(),
        lock_wait: LOCK_WAIT.read(),
        turn: TOTAL.read(),
        sessions: Vec::new(),
        fanout: total(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_split_at_their_edges() {
        let cases = [
            (0, 0),
            (1023, 0),
            (1024, 1),
            (2047, 1),
            (2048, 2),
            ((1 << 32) - 1, 22),
            (1 << 32, 23),
        ];
        for (ns, bucket) in cases {
            let one = Histogram::new();
            one.record(Duration::from_nanos(ns));
            let read = one.read();
            assert_eq!(read.counts[bucket], 1, "{ns} ns");
            assert_eq!(read.count, 1);
        }
        let huge = Histogram::new();
        huge.record(Duration::MAX);
        let read = huge.read();
        assert_eq!(read.counts[BUCKETS - 1], 1);
        assert_eq!(read.sum_ns, u64::MAX);
    }

    #[test]
    fn snapshot_counts_and_edges_are_consistent() {
        let histogram = Histogram::new();
        for ns in [5, 1500, 1500, 3_000_000] {
            histogram.record(Duration::from_nanos(ns));
        }
        let read = histogram.read();
        assert_eq!(read.counts.len(), BUCKETS);
        assert_eq!(read.upper_ns.len(), BUCKETS - 1);
        assert_eq!(
            (read.upper_ns[0], read.upper_ns[BUCKETS - 2]),
            (1 << 10, 1 << 32)
        );
        assert!(read.upper_ns.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(read.count, 4);
        assert_eq!(read.count, read.counts.iter().sum::<u64>());
        assert_eq!(read.sum_ns, 5 + 3000 + 3_000_000);
    }

    #[test]
    fn a_free_lock_records_nothing() {
        let waits = Histogram::new();
        let mutex = std::sync::Mutex::new(1);
        assert_eq!(*crate::lock_into(&mutex, &waits), 1);
        assert_eq!(waits.read().count, 0);
    }

    #[test]
    fn a_contended_lock_records_one_wait() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let waits = Histogram::new();
        let mutex = std::sync::Mutex::new(());
        let entering = AtomicBool::new(false);
        let held = crate::lock_into(&mutex, &waits);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                entering.store(true, Ordering::SeqCst);
                drop(crate::lock_into(&mutex, &waits));
            });
            while !entering.load(Ordering::SeqCst) {
                std::thread::yield_now();
            }
            // long enough that the waiter, even if descheduled for a
            // while, still finds the mutex held when it first asks
            std::thread::sleep(Duration::from_millis(200));
            drop(held);
        });
        let read = waits.read();
        assert_eq!(read.count, 1);
        assert!(read.sum_ns >= 1_000_000, "waited {} ns", read.sum_ns);
    }

    #[test]
    fn a_poisoned_lock_still_yields_its_guard() {
        let waits = Histogram::new();
        let mutex = std::sync::Mutex::new(7);
        let _ = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let _guard = mutex.lock().unwrap();
                    panic!("poison the mutex");
                })
                .join()
        });
        assert!(mutex.is_poisoned());
        assert_eq!(*crate::lock_into(&mutex, &waits), 7);
        assert_eq!(waits.read().count, 0);
    }

    fn nap() {
        std::thread::sleep(Duration::from_millis(30));
    }

    #[test]
    fn a_clock_charges_every_nanosecond_once() {
        let slots = Arc::new(Slots::default());
        let elapsed = std::thread::spawn({
            let slots = slots.clone();
            move || {
                let start = Instant::now();
                let installed = install(slots);
                nap();
                {
                    let _model = enter(Regime::Model);
                    nap();
                    {
                        let _journal = enter(Regime::Journal);
                        nap();
                    }
                    // a guard that restored the wrong regime shows here
                    nap();
                }
                {
                    let _tools = enter(Regime::Tools);
                    nap();
                }
                drop(installed);
                start.elapsed()
            }
        })
        .join()
        .unwrap();
        let read = slots.read();
        let floor = 30_000_000;
        assert!(read.other_ns >= floor && read.model_ns >= floor);
        assert!(read.journal_ns >= floor && read.tools_ns >= floor);
        assert!(read.model_ns >= 2 * floor);
        assert_eq!((read.human_ns, read.lock_ns), (0, 0));
        let sum = read.other_ns + read.model_ns + read.tools_ns + read.journal_ns;
        let measured = u64::try_from(elapsed.as_nanos()).unwrap();
        assert!(sum <= measured, "{sum} > {measured}");
        // the thread can be descheduled between the outer measurements
        // and the clock, which is time no regime owns; the upper bound
        // stays exact.
        assert!(sum >= measured - measured / 20, "{sum} << {measured}");
    }

    #[test]
    fn enter_without_a_clock_charges_nothing() {
        let slots = Arc::new(Slots::default());
        std::thread::scope(|scope| {
            // a thread without a clock
            scope.spawn(|| drop(enter(Regime::Model)));
            // a clock on this thread is not charged by another one
            let installed = std::thread::spawn({
                let slots = slots.clone();
                move || {
                    let installed = install(slots);
                    std::thread::sleep(Duration::from_millis(50));
                    drop(installed);
                }
            });
            scope.spawn(|| {
                let _model = enter(Regime::Model);
                nap();
            });
            installed.join().unwrap();
        });
        assert_eq!(slots.read().model_ns, 0);
    }
}
