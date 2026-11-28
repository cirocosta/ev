//! The hub with its runtime: a firehose load, and task lifetimes.
//!
//! This is its own test target, not a module of the combined binary:
//! its load tests bound a lag and hold the process alone, because a lag
//! bound means nothing while other tests take the cores.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ev_live::{
    Batch, BoxFuture, Config, DirectoryUpdate, Firehose, Hub, Params, SessionKey, SessionSnap,
    Signal, Slot, Source, Status, Wakes,
};
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

const INTERVAL: Duration = Duration::from_millis(8);

/// The tests that load every core run one at a time: a lag bound means
/// nothing while another test takes the cores.
static HEAVY: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

fn wait_for(what: impl std::fmt::Display, limit: Duration, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < limit, "timed out after {limit:?}: {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

const REPLAY_IDLE: Duration = Duration::from_secs(8);
// bound the fixture even if replay keeps making tiny advances.
const REPLAY_LIMIT: Duration = Duration::from_secs(60);

fn replay_ready(
    elapsed: Duration,
    progress: &mut [(u64, Duration)],
    follows: impl Iterator<Item = (bool, u64)>,
) -> Result<bool, usize> {
    let mut all_live = true;
    for (index, (live, folded)) in follows.enumerate() {
        if live {
            continue;
        }
        all_live = false;
        let (high_water, last_advance) = &mut progress[index];
        // only new folded events on this follow show replay progress.
        if folded > *high_water {
            *high_water = folded;
            *last_advance = elapsed;
        } else if elapsed.saturating_sub(*last_advance) >= REPLAY_IDLE {
            return Err(index);
        }
    }
    Ok(all_live)
}

#[test]
fn replay_wait_allows_slow_progress_but_names_a_stalled_follow() {
    let mut progress = [(0, Duration::ZERO); 2];
    let mut check = |secs, follows: [(bool, u64); 2]| {
        replay_ready(
            Duration::from_secs(secs),
            &mut progress,
            follows.into_iter(),
        )
    };

    assert_eq!(check(0, [(false, 0), (false, 0)]), Ok(false));
    assert_eq!(check(5, [(false, 10), (false, 10)]), Ok(false));
    assert_eq!(check(8, [(false, 20), (false, 10)]), Ok(false));
    assert_eq!(check(12, [(true, 30), (false, 9)]), Ok(false));
    assert_eq!(check(13, [(true, 40), (false, 10)]), Err(1));
    assert_eq!(check(14, [(true, 50), (true, 20)]), Ok(true));
}

fn wait_for_replay(firehose: &Firehose, keys: &[SessionKey], slots: &[Slot<SessionSnap>]) {
    let every_follow_live = std::fmt::from_fn(|f| {
        write!(f, "every follow live")?;
        for (key, slot) in keys.iter().zip(slots) {
            let (snap, generation) = slot.load_with_generation();
            if snap.status != Status::Live {
                write!(
                    f,
                    "\n{key:?}: {:?}, generation {generation}, folded {}, delivered {}",
                    snap.status,
                    snap.seq,
                    firehose.delivered(key)
                )?;
            }
        }
        Ok(())
    });
    let started = Instant::now();
    let mut progress = vec![(0, Duration::ZERO); slots.len()];
    wait_for(&every_follow_live, REPLAY_LIMIT, || {
        let follows = slots.iter().map(|slot| {
            let snap = slot.load();
            (snap.status == Status::Live, snap.seq)
        });
        replay_ready(started.elapsed(), &mut progress, follows).unwrap_or_else(|index| {
            panic!(
                "no folded replay progress for {REPLAY_IDLE:?} on {:?}: {every_follow_live}",
                keys[index]
            )
        })
    });
}

/// Reads slots the way a UI does for `span`: on a wake, generation
/// first, then a load only of what changed. Returns the longest `lag`
/// seen and the number of loads.
fn read_for(slots: &[Slot<SessionSnap>], wakes: &Wakes, span: Duration) -> (Duration, usize) {
    let mut seen = vec![0; slots.len()];
    let (mut max_lag, mut reads) = (Duration::ZERO, 0);
    let from = Instant::now();
    while from.elapsed() < span {
        std::thread::sleep(Duration::from_millis(2));
        if !wakes.take() {
            continue;
        }
        for (at, slot) in slots.iter().enumerate() {
            if slot.generation() != seen[at] {
                seen[at] = slot.generation();
                max_lag = max_lag.max(slot.load().lag);
                reads += 1;
            }
        }
    }
    (max_lag, reads)
}

#[test]
fn a_firehose_load_stays_live_and_wakes_the_ui_rarely() {
    let _alone = HEAVY.lock();
    let firehose = Arc::new(Firehose::new(Params {
        seed: 7,
        sessions: 2000,
        summary_changes_per_sec: 500.0,
        replay_events: 20_000,
        events_per_sec: 2000.0,
        ..Params::default()
    }));
    let notifies = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&notifies);
    let wakes = Wakes::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });
    let config = Config {
        workers: 3,
        publish_interval: INTERVAL,
        retain_closed: 4,
        ..Config::default()
    };
    let hub = Hub::new(firehose.clone(), wakes.clone(), config);
    let directory = hub.directory();
    directory.watch(true);
    wait_for("the directory listing", Duration::from_secs(5), || {
        directory.load().total == 2000
    });

    let keys: Vec<SessionKey> = (0..8)
        .map(|n| firehose.key(n).expect("key").clone())
        .collect();
    let slots: Vec<_> = keys.iter().map(|key| hub.open(key.clone())).collect();
    assert!(
        slots.iter().all(|s| s.load().status == Status::Connecting),
        "open returns a Connecting snapshot at once"
    );
    for slot in &slots {
        slot.watch(true);
    }
    wait_for_replay(&firehose, &keys, &slots);
    let after_replay: Vec<u64> = slots.iter().map(|s| s.load().seq).collect();
    assert!(after_replay.iter().all(|seq| *seq >= 20_000));

    let (_max_lag, reads) = read_for(&slots, &wakes, Duration::from_secs(2));
    firehose.pause_live();
    wait_for(
        "the follows to fold what was sent",
        Duration::from_secs(3),
        || {
            slots
                .iter()
                .zip(&keys)
                .all(|(slot, key)| slot.load().seq == firehose.delivered(key))
        },
    );

    let mut folded = 0;
    for (slot, (key, replayed)) in slots.iter().zip(keys.iter().zip(&after_replay)) {
        let snap = slot.load();
        assert_eq!(snap.status, Status::Live);
        assert_eq!(
            snap.seq,
            firehose.delivered(key),
            "seq is what was generated"
        );
        assert_eq!(snap.events, snap.seq, "every persisted event was folded");
        assert!(
            snap.seq > *replayed + 1000,
            "the live phase delivered events"
        );
        assert!(!snap.rows.is_empty() && !snap.title.is_empty());
        folded += snap.events;
    }
    let notifies = notifies.load(Ordering::SeqCst);
    assert!(notifies > 0, "watched slots wake the UI");
    assert!(
        notifies * 50 < usize::try_from(folded).expect("small"),
        "{notifies} wakes for {folded} events"
    );
    assert!(reads > 0 && directory.generation() > 1);
    hub.shutdown();
}

/// A source whose follows only wait, and count themselves.
struct Probe {
    alive: Arc<AtomicUsize>,
}

struct Counted(Arc<AtomicUsize>);

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Source for Probe {
    fn follow(
        &self,
        _session: SessionKey,
        _after: u64,
        cancel: CancellationToken,
        out: Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        let alive = Arc::clone(&self.alive);
        Box::pin(async move {
            alive.fetch_add(1, Ordering::SeqCst);
            let _counted = Counted(alive);
            // a Connected signal shows the follow reached its folder.
            let _ = out.send(Batch::now(vec![Signal::Connected])).await;
            cancel.cancelled().await;
        })
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        // holding the sender keeps the directory task waiting.
        Box::pin(async move {
            let _out = out;
            cancel.cancelled().await;
        })
    }
}

fn probe_hub(retain_closed: usize) -> (Hub, Arc<AtomicUsize>) {
    let alive = Arc::new(AtomicUsize::new(0));
    let source = Arc::new(Probe {
        alive: Arc::clone(&alive),
    });
    let config = Config {
        workers: 2,
        publish_interval: INTERVAL,
        retain_closed,
        ..Config::default()
    };
    (Hub::new(source, Wakes::new(|| {}), config), alive)
}

fn key(n: usize) -> SessionKey {
    SessionKey::new("m", &format!("s{n}"))
}

#[test]
fn close_keeps_the_newest_closed_follows_and_cancels_the_rest() {
    let (hub, alive) = probe_hub(2);
    let limit = Duration::from_secs(2);
    let base = hub.tasks();
    assert_eq!(
        base, 4,
        "the directory's two tasks, the outcomes and the garbage"
    );
    let slots: Vec<_> = (0..6).map(|n| hub.open(key(n))).collect();
    wait_for("six follows", limit, || alive.load(Ordering::SeqCst) == 6);
    assert_eq!(hub.tasks(), base + 12);

    for n in 0..4 {
        hub.close(&key(n));
    }
    // s0 and s1 are the oldest closed: cancelled. s2 and s3 stay.
    wait_for("the oldest closed follows to stop", limit, || {
        alive.load(Ordering::SeqCst) == 4
    });
    wait_for("their tasks to end", limit, || hub.tasks() == base + 8);

    // a retained follow reopens as the same slot, no new task.
    let again = hub.open(key(2));
    assert_eq!(again.load().id, slots[2].load().id);
    assert!(
        Arc::ptr_eq(&again.load(), &slots[2].load()),
        "the same slot"
    );
    assert_eq!(hub.tasks(), base + 8);

    // s2 is open again, so closing s4 and s5 retains s3, s4, s5 minus
    // the oldest.
    hub.close(&key(4));
    hub.close(&key(5));
    wait_for("s3 to be cancelled", limit, || {
        alive.load(Ordering::SeqCst) == 3
    });
    // a double close does nothing.
    hub.close(&key(5));
    hub.close(&key(99));
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(alive.load(Ordering::SeqCst), 3);

    let started = Instant::now();
    hub.shutdown();
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "shutdown is prompt"
    );
    assert_eq!(
        alive.load(Ordering::SeqCst),
        0,
        "no follow outlives shutdown"
    );
}

#[test]
fn open_never_waits_for_the_source() {
    let (hub, alive) = probe_hub(1);
    let started = Instant::now();
    let slot = hub.open(key(1));
    assert!(started.elapsed() < Duration::from_millis(50));
    assert_eq!(slot.load().status, Status::Connecting);
    assert_eq!(slot.generation(), 0);
    wait_for("the follow to start", Duration::from_secs(2), || {
        alive.load(Ordering::SeqCst) == 1
    });
    // the probe's Connected signal reaches the folder, which publishes
    // once the replay's 50 ms pass.
    wait_for("a replaying snapshot", Duration::from_secs(2), || {
        slot.load().status == Status::Replaying
    });
    drop(hub);
    wait_for(
        "a dropped hub to stop its tasks",
        Duration::from_secs(2),
        || alive.load(Ordering::SeqCst) == 0,
    );
}

#[test]
fn retired_snapshots_are_freed_by_the_runtime() {
    let (hub, _alive) = probe_hub(1);
    let snap = Arc::new(SessionSnap::connecting("s".into()));
    for _ in 0..1000 {
        // a burst: the runtime frees all of it, none on this thread.
        hub.retire(Arc::clone(&snap));
    }
    wait_for("the runtime to free them", Duration::from_secs(2), || {
        Arc::strong_count(&snap) == 1
    });
    let directory = hub.directory().load();
    hub.retire(Arc::clone(&directory));
    wait_for(
        "a directory snapshot to be freed",
        Duration::from_secs(2),
        || Arc::strong_count(&directory) == 2,
    );
}

/// A source that ignores its cancellation, as a stuck transport would.
struct Deaf;

impl Source for Deaf {
    fn follow(
        &self,
        _session: SessionKey,
        _after: u64,
        _cancel: CancellationToken,
        out: Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let _out = out;
            std::future::pending::<()>().await;
        })
    }

    fn watch(
        &self,
        _cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let _out = out;
            std::future::pending::<()>().await;
        })
    }
}

#[test]
fn shutdown_does_not_wait_for_a_source_that_ignores_cancellation() {
    let config = Config {
        workers: 2,
        shutdown_grace: Duration::from_millis(150),
        ..Config::default()
    };
    let hub = Hub::new(Arc::new(Deaf), Wakes::new(|| {}), config);
    let _slot = hub.open(key(1));
    let started = Instant::now();
    hub.shutdown();
    let took = started.elapsed();
    assert!(
        took >= Duration::from_millis(150),
        "it waited for the grace: {took:?}"
    );
    assert!(took < Duration::from_secs(5), "and then gave up: {took:?}");
}

/// A session that does not exist for the first `absent` attempts.
struct Late {
    attempts: Arc<AtomicUsize>,
    absent: usize,
}

impl Source for Late {
    fn follow(
        &self,
        _session: SessionKey,
        _after: u64,
        cancel: CancellationToken,
        out: Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
        let present = attempt > self.absent;
        Box::pin(async move {
            let signal = if present {
                Signal::Connected
            } else {
                Signal::Missing
            };
            let _ = out.send(Batch::now(vec![signal])).await;
            if present {
                cancel.cancelled().await;
            }
        })
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let _out = out;
            cancel.cancelled().await;
        })
    }
}

#[test]
fn a_session_that_appears_late_is_followed_without_showing_missing() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let source = Arc::new(Late {
        attempts: Arc::clone(&attempts),
        absent: 2,
    });
    let hub = Hub::new(source, Wakes::new(|| {}), Config::default());
    let slot = hub.open(key(7));
    wait_for("the follow to connect", Duration::from_secs(5), || {
        slot.load().status == Status::Replaying
    });
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        3,
        "two misses, then it came"
    );
    assert_ne!(slot.load().status, Status::Missing);
    hub.shutdown();
}

/// Session `long` replays 300,000 events; every other session is short.
struct Mixed {
    long: SessionKey,
    heavy: Firehose,
    light: Firehose,
}

impl Source for Mixed {
    fn follow(
        &self,
        session: SessionKey,
        after: u64,
        cancel: CancellationToken,
        out: Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        if session == self.long {
            self.heavy.follow(session, after, cancel, out)
        } else {
            self.light.follow(session, after, cancel, out)
        }
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        self.light.watch(cancel, out)
    }
}

/// The replay's persisted events per batch and the folder's chunk: a
/// batch is folded in `ceil(batch / chunk)` chunks, and the folder yields
/// between them, so each batch yields at least `3` times.
const YIELDS_PER_BATCH: u64 = 3;

/// A long replay is folded a chunk at a time, yielding between chunks,
/// and another follow keeps publishing while it runs. The test counts
/// both instead of reading a clock: how long a stall lasts is the perf
/// case `live.hub.replay_lag`'s to measure, since it depends on the
/// machine's load.
#[test]
fn a_long_replay_yields_between_chunks_and_another_follow_keeps_publishing() {
    const REPLAY: usize = 300_000;
    let _alone = HEAVY.lock();
    let params = |replay_events| Params {
        seed: 9,
        sessions: 4,
        summary_changes_per_sec: 0.0,
        replay_events,
        events_per_sec: 2000.0,
        ..Params::default()
    };
    let (heavy, light) = (Firehose::new(params(REPLAY)), Firehose::new(params(500)));
    let long = heavy.key(0).expect("key").clone();
    let quick = heavy.key(1).expect("key").clone();
    let source = Arc::new(Mixed {
        long: long.clone(),
        heavy,
        light,
    });
    let config = Config {
        workers: 4,
        publish_interval: INTERVAL,
        ..Config::default()
    };
    let hub = Hub::new(source, Wakes::new(|| {}), config);
    let live = hub.open(quick);
    wait_for(
        "the short follow to be live",
        Duration::from_secs(10),
        || live.load().status == Status::Live,
    );
    let yields_before = hub.chunk_yields();
    let long_slot = hub.open(long);
    // the other follow's publishes between the replay's first and last.
    wait_for(
        "the replay's first publish",
        Duration::from_secs(60),
        || long_slot.generation() > 0,
    );
    let first = live.generation();
    wait_for("the replay to end", Duration::from_secs(300), || {
        long_slot.load().status == Status::Live
    });
    let during = live.generation() - first;
    assert!(
        during >= 5,
        "the other follow published {during} times during a {REPLAY}-event replay"
    );
    // 512 events a batch, 128 to a chunk: every batch yields between its
    // chunks, 585 whole batches.
    let yields = hub.chunk_yields() - yields_before;
    assert!(
        yields >= (REPLAY as u64 / 512) * YIELDS_PER_BATCH,
        "the replaying folder yielded {yields} times"
    );
    assert!(long_slot.load().events >= REPLAY as u64);
    hub.shutdown();
}
