//! Always-on duration histograms: journal syncs, and the time threads
//! block on a contended lock taken through the crate's `lock` helper,
//! including each session's own, read through `GET /v1/server/timing`.
//! The same route splits each turn thread's time into `Regime`s; the
//! model regime covers provider calls and the hosted Claude Code
//! runtime's run. It also serves each session's subscriber counts.
//! The server times its requests in its own [`Histogram`]s.
//!
//! A record costs two relaxed atomic adds. A regime switch adds four
//! relaxed stores for its sequence lock. A sync adds one clock pair
//! around the fsync. An uncontended lock reads no clock; only a lock that
//! would block does. Not counted: a condvar's re-acquire inside
//! `wait_timeout` does not go through `lock`, and syncs made outside the
//! journal code, such as blobs and stores, do not pass the journal's
//! `sync`.
use ev_protocol::timing::{Fanout as FanoutWire, Histogram as Wire, Regimes, Timing};
use std::cell::RefCell;
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::atomic::{
    AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
    fence,
};
use std::time::{Duration, Instant};

impl crate::Manager {
    /// The timing histograms, process totals and each loaded session's
    /// turn-thread time by regime and subscriber counts. Under the session
    /// map's lock it briefly takes each session's subscriber list, never
    /// the session's state.
    pub fn timing(&self) -> ev_protocol::timing::Timing {
        let mut timing = snapshot();
        // an id is cloned only for a session that has charged time, counted
        // for a subscriber, or has one.
        timing.sessions = crate::lock(&self.sessions)
            .iter()
            .filter_map(|(id, session)| {
                let turn = session.timing.read();
                let fanout = session.fanout.read();
                let subscribers: Vec<_> = crate::lock(&session.subscribers)
                    .diagnostics
                    .values()
                    .map(|lag| lag.read())
                    .collect();
                (turn != ev_protocol::timing::Regimes::default()
                    || fanout != ev_protocol::timing::Fanout::default()
                    || !subscribers.is_empty())
                .then(|| ev_protocol::timing::SessionTiming {
                    id: id.clone(),
                    turn,
                    worst_sync_ns: Some(session.worst_sync.load(Relaxed)),
                    fanout,
                    subscribers,
                })
            })
            .collect();
        timing.sessions.sort_by(|a, b| a.id.cmp(&b.id));
        timing
    }
}

const BUCKETS: usize = 24;

/// Durations counted in buckets that double from 1 us: bucket 0 is below
/// 2^10 ns, bucket i is [2^(9+i), 2^(10+i)) ns, and the last is 2^32 ns
/// (about 4.3 s) and above. Aligned like the perf harness's `Shard`, so
/// two histograms never share a cache line.
#[repr(align(128))]
pub struct Histogram {
    counts: [AtomicU64; BUCKETS],
    sum_ns: AtomicU64,
}

impl Histogram {
    // const for the statics; a Default would add nothing
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self {
            counts: [const { AtomicU64::new(0) }; BUCKETS],
            sum_ns: AtomicU64::new(0),
        }
    }

    pub fn record(&self, elapsed: Duration) {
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

    pub fn read(&self) -> Wire {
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

/// The origin of the instants `Slots` publish as nanoseconds.
static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);

fn since_epoch(at: Instant) -> u64 {
    u64::try_from(at.saturating_duration_since(*EPOCH).as_nanos()).unwrap_or(u64::MAX)
}

/// One session's turn-thread nanoseconds by regime, and the regime its
/// clock is in, so a reading also counts a model call or a tool still
/// running. The thread's `Clock` writes them as one change behind a
/// sequence lock: it has one writer, and a reader retries rather than
/// see a regime both charged and still open.
#[derive(Default)]
pub(crate) struct Slots {
    ns: [AtomicU64; 6],
    /// Odd while the clock writes.
    seq: AtomicU64,
    /// The open regime plus one, or 0 with no clock installed.
    open: AtomicU64,
    /// When the open regime began, in nanoseconds since `EPOCH`.
    since: AtomicU64,
}

impl Slots {
    const fn new() -> Self {
        Self {
            ns: [const { AtomicU64::new(0) }; 6],
            seq: AtomicU64::new(0),
            open: AtomicU64::new(0),
            since: AtomicU64::new(0),
        }
    }

    /// Change the slots as one write a reader sees whole or not at all.
    fn write(&self, change: impl FnOnce(&Self)) {
        let seq = self.seq.load(Relaxed);
        self.seq.store(seq.wrapping_add(1), Relaxed);
        fence(Release);
        change(self);
        self.seq.store(seq.wrapping_add(2), Release);
    }

    /// Each regime's time so far, the open one up to now.
    pub(crate) fn read(&self) -> Regimes {
        let mut spins = 0_u32;
        let (mut ns, open, elapsed) = loop {
            let seq = self.seq.load(Acquire);
            if seq.is_multiple_of(2) {
                let ns: [u64; 6] = std::array::from_fn(|at| self.ns[at].load(Relaxed));
                let (open, since) = (self.open.load(Relaxed), self.since.load(Relaxed));
                let now = since_epoch(Instant::now());
                fence(Acquire);
                if self.seq.load(Relaxed) == seq {
                    break (ns, open, now.saturating_sub(since));
                }
            }
            // a writer descheduled mid-write holds readers until it runs.
            spins += 1;
            if spins < 64 {
                std::hint::spin_loop();
            } else {
                std::thread::yield_now();
            }
        };
        let open = open
            .checked_sub(1)
            .and_then(|at| usize::try_from(at).ok())
            .and_then(|at| ns.get_mut(at));
        if let Some(open) = open {
            *open = open.saturating_add(elapsed);
        }
        let ns = |regime: Regime| ns[regime as usize];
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

/// Every session's slots added together, charged as each regime ends:
/// the sessions' open regimes are not in it.
static TOTAL: Slots = Slots::new();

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
    /// `to` current, or none when the clock goes, and return the one it
    /// replaces.
    fn switch(&mut self, to: Option<Regime>) -> Regime {
        let (slots, from, since) = (&*self.slots, self.regime, self.since);
        let mut now = since;
        slots.write(|slots| {
            // read inside the write, so a reading taken before it ends
            // never counts past the instant charged here.
            now = Instant::now();
            charge(slots, from, now - since);
            slots.open.store(to.map_or(0, |to| to as u64 + 1), Relaxed);
            slots.since.store(since_epoch(now), Relaxed);
        });
        self.since = now;
        std::mem::replace(&mut self.regime, to.unwrap_or(from))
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
    let since = Instant::now();
    slots.write(|slots| {
        slots.open.store(Regime::Other as u64 + 1, Relaxed);
        slots.since.store(since_epoch(since), Relaxed);
    });
    let clock = Clock {
        slots,
        regime: Regime::Other,
        since,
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
                clock.switch(None);
            }
        });
    }
}

/// Time on this thread goes to a regime until dropped, then to the one
/// before it. Does nothing on a thread without a clock.
pub(crate) struct Entered(Option<Regime>, NotSend);

pub(crate) fn enter(regime: Regime) -> Entered {
    let previous = CLOCK
        .try_with(|cell| {
            cell.borrow_mut()
                .as_mut()
                .map(|clock| clock.switch(Some(regime)))
        })
        .ok()
        .flatten();
    Entered(previous, PhantomData)
}

impl Drop for Entered {
    fn drop(&mut self) {
        if let Some(previous) = self.0 {
            let _ = CLOCK.try_with(|cell| {
                if let Some(clock) = cell.borrow_mut().as_mut() {
                    clock.switch(Some(previous));
                }
            });
        }
    }
}

/// One session's subscriber counts, each a monotonic count read as it
/// stands. `publish` writes `dropped` and `removed` only when a queue is
/// full, under the session's lock, so `bump` adds with a plain load and
/// store; stream tasks add `reattached`.
#[derive(Default)]
pub(crate) struct Fanout {
    pub(crate) dropped: AtomicU64,
    pub(crate) removed: AtomicU64,
    pub(crate) reattached: AtomicU64,
}

/// Add `n` to a counter that one thread at a time writes.
pub(crate) fn bump(counter: &AtomicU64, n: u64) {
    counter.store(counter.load(Relaxed).wrapping_add(n), Relaxed);
}

impl Fanout {
    const fn new() -> Self {
        Self {
            dropped: AtomicU64::new(0),
            removed: AtomicU64::new(0),
            reattached: AtomicU64::new(0),
        }
    }

    pub(crate) fn read(&self) -> FanoutWire {
        FanoutWire {
            dropped: self.dropped.load(Relaxed),
            removed: self.removed.load(Relaxed),
            reattached: self.reattached.load(Relaxed),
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
        GONE.dropped.fetch_add(gone.dropped, Relaxed);
        GONE.removed.fetch_add(gone.removed, Relaxed);
        GONE.reattached.fetch_add(gone.reattached, Relaxed);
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

/// Add `one` session's counts to `total`: sums of monotonic counts.
fn add(total: &mut FanoutWire, one: &FanoutWire) {
    total.dropped = total.dropped.wrapping_add(one.dropped);
    total.removed = total.removed.wrapping_add(one.removed);
    total.reattached = total.reattached.wrapping_add(one.reattached);
}

/// The histograms and process totals; the manager adds its sessions.
pub(crate) fn snapshot() -> Timing {
    Timing {
        journal_sync: SYNC.read(),
        lock_wait: LOCK_WAIT.read(),
        turn: TOTAL.read(),
        sessions: Vec::new(),
        fanout: total(),
        requests: Vec::new(),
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
    fn a_reading_counts_the_open_regime_once() {
        let slots = Arc::new(Slots::default());
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer = std::thread::spawn({
            let (slots, stop) = (slots.clone(), stop.clone());
            move || {
                let installed = install(slots);
                // real switches sit around a sync, a provider call or a
                // contended lock; a yield stands in for that work.
                while !stop.load(Relaxed) {
                    drop(enter(Regime::Model));
                    std::thread::yield_now();
                    drop(enter(Regime::Journal));
                    std::thread::yield_now();
                }
                drop(installed);
            }
        });
        // a regime both charged and still open would count twice, and the
        // next reading would come out lower.
        let sum = |r: &Regimes| r.other_ns + r.model_ns + r.journal_ns;
        let mut last = 0;
        for _ in 0..5_000 {
            let now = sum(&slots.read());
            assert!(now >= last, "{now} < {last}");
            last = now;
        }
        stop.store(true, Relaxed);
        writer.join().unwrap();
        // with no clock, nothing is open: readings stand still.
        let closed = slots.read();
        assert!(sum(&closed) >= last);
        nap();
        assert_eq!(slots.read(), closed);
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
