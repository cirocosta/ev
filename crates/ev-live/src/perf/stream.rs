//! The cases that fold events: one batch into a long session, a whole
//! replay, and the whole hub under load as the UI thread sees it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_gauge::{Run, Sample, measure};

use crate::directory::{DirectorySnap, DirectoryUpdate, SessionKey};
use crate::firehose::journal::Journal;
use crate::firehose::{Firehose, Params};
use crate::hub::{Config, Hub};
use crate::session::{Folder, SessionSnap, Status};
use crate::slot::{Slot, Wakes};
use crate::source::{Batch, BoxFuture, Signal, Source};
use crate::tree::Change;

/// Events a second, from a count and the nanoseconds it took.
#[allow(clippy::cast_precision_loss)] // counts here stay far below 2^52.
fn per_sec(count: u64, nanos: u64) -> f64 {
    count as f64 / (nanos.max(1) as f64 / 1e9)
}

#[allow(clippy::cast_precision_loss)] // counts here stay far below 2^52.
fn float(count: u64) -> f64 {
    count as f64
}

/// A session that already holds `events` persisted events, and the
/// generator that made them.
pub(super) fn history(events: u64, id: &str) -> (Folder, Journal) {
    let mut journal = Journal::new(7, id, "/work");
    let mut folder = Folder::new(id.into());
    folder.apply(vec![Signal::Connected]);
    let mut batch = Vec::with_capacity(1100);
    while journal.seq() < events {
        journal.step(&mut batch, false);
        if batch.len() >= 1024 {
            folder.apply(std::mem::take(&mut batch));
        }
    }
    folder.apply(batch);
    drop(folder.snapshot(Duration::ZERO));
    (folder, journal)
}

/// A publish of a long open turn: one more event folds into a turn that
/// already holds 20,000 tool rounds, and the snapshot goes out. The cost
/// must follow what the event touched, not the turn's length.
pub(super) fn publish_open_turn(run: &mut Run) {
    let id = "open";
    let mut journal = Journal::new(13, id, "/work").shaped(20_000, 2);
    let mut folder = Folder::new(id.into());
    folder.apply(vec![Signal::Connected]);
    let mut batch = Vec::with_capacity(1100);
    // 4 events open the turn, each round is 2: stay inside the turn.
    while journal.seq() < 39_000 {
        journal.step(&mut batch, false);
        if batch.len() >= 1024 {
            folder.apply(std::mem::take(&mut batch));
        }
    }
    folder.apply(batch);
    let snap = folder.snapshot(Duration::ZERO);
    assert!(
        snap.running && snap.rows.len() > 19_000,
        "the turn is open and long"
    );
    drop(snap);
    let events: Vec<Vec<Signal>> = (0..300)
        .map(|_| {
            let mut one = Vec::with_capacity(2);
            journal.step(&mut one, false);
            one
        })
        .collect();
    for one in events {
        let snapshot = run.sample(|| {
            folder.apply(one);
            folder.snapshot(Duration::ZERO)
        });
        drop(snapshot);
    }
}

/// Fold and derive one batch of 256 events into a session that holds
/// 100,000, with the snapshot that publishes it.
pub(super) fn fold_batch(run: &mut Run) {
    let (mut folder, mut journal) = history(100_000, "fold");
    let batches: Vec<Vec<Signal>> = (0..200)
        .map(|_| {
            let mut batch = Vec::with_capacity(270);
            while batch.len() < 256 {
                journal.step(&mut batch, true);
            }
            batch
        })
        .collect();
    let (mut events, mut nanos, mut applying) = (0u64, 0u64, 0u64);
    for batch in batches {
        events += u64::try_from(batch.len()).unwrap_or(0);
        let ((snapshot, applied), sample) = measure(|| {
            let started = Instant::now();
            folder.apply(batch);
            let applied = started.elapsed();
            (folder.snapshot(Duration::ZERO), applied)
        });
        applying += u64::try_from(applied.as_nanos()).unwrap_or(0);
        nanos += sample.nanos;
        run.record(sample);
        drop(snapshot);
    }
    run.note("events_per_sec", per_sec(events, nanos));
    // the rest of the time is deriving rows and building the snapshot.
    run.note("fold_share", float(applying) / float(nanos.max(1)));
}

/// Fold and derive a 300,000-event replay from scratch. Generating the
/// events is not timed; folding them and the snapshots a replay
/// publishes every 16,000 events are.
pub(super) fn replay_300k(run: &mut Run) {
    const EVENTS: u64 = 300_000;
    let mut journal = Journal::new(11, "replay", "/work");
    let mut folder = Folder::new("replay".into());
    let mut total = Sample::default();
    let mut chunk = 0u64;
    folder.apply(vec![Signal::Connected]);
    while journal.seq() < EVENTS {
        let mut batch = Vec::with_capacity(1100);
        while batch.len() < 1024 && journal.seq() < EVENTS {
            journal.step(&mut batch, false);
        }
        chunk += 1;
        let last = journal.seq() >= EVENTS;
        let (snapshot, sample) = measure(|| {
            folder.apply(batch);
            (last || chunk.is_multiple_of(16)).then(|| folder.snapshot(Duration::ZERO))
        });
        total.nanos += sample.nanos;
        total.allocs += sample.allocs;
        total.alloc_bytes += sample.alloc_bytes;
        total.instructions += sample.instructions;
        drop(snapshot);
    }
    run.record(total);
    run.note("events_per_sec", per_sec(EVENTS, total.nanos));
}

/// A replay of one early user message and then one tool-heavy turn of
/// more than 200,000 output rows, published every 16 batches as a long
/// replay does. `Snapshot::latest_user_row` is kept as the rows derive,
/// so a publish does not walk the feed to place the reader's latest
/// message: the idle snapshots at the end, each of which reads it, show
/// what a publish of a settled 200,000-row feed costs in all.
pub(super) fn replay_long_turn(run: &mut Run) {
    const ROUNDS: u32 = 36_000;
    let mut journal = Journal::new(17, "long", "/work").shaped(ROUNDS, 400);
    let mut folder = Folder::new("long".into());
    let mut total = Sample::default();
    let mut chunk = 0u64;
    folder.apply(vec![Signal::Connected]);
    let events = 4 + 2 * u64::from(ROUNDS);
    let mut published = 0u64;
    while journal.seq() < events {
        let mut batch = Vec::with_capacity(1100);
        while batch.len() < 1024 && journal.seq() < events {
            journal.step(&mut batch, false);
        }
        chunk += 1;
        let last = journal.seq() >= events;
        let (snapshot, sample) = measure(|| {
            folder.apply(batch);
            (last || chunk.is_multiple_of(16)).then(|| folder.snapshot(Duration::ZERO))
        });
        published += u64::from(snapshot.is_some());
        total.nanos += sample.nanos;
        total.allocs += sample.allocs;
        total.alloc_bytes += sample.alloc_bytes;
        total.instructions += sample.instructions;
        drop(snapshot);
    }
    run.record(total);
    let snap = folder.snapshot(Duration::ZERO);
    let outputs = snap
        .rows
        .iter()
        .filter(|row| matches!(&*row.body, crate::row::RowBody::Output(_)))
        .count();
    assert!(outputs > 200_000, "{outputs} output rows");
    let prompt = snap
        .rows
        .iter()
        .find(|row| matches!(&*row.body, crate::row::RowBody::Text(b) if b.role == crate::row::Role::User))
        .map(|row| row.id);
    assert_eq!(
        snap.latest_user_row, prompt,
        "the early user message, kept through the whole turn"
    );
    let started = Instant::now();
    for _ in 0..200 {
        drop(folder.snapshot(Duration::ZERO));
    }
    run.note("output_rows", float(outputs as u64));
    run.note("publishes", float(published));
    run.note(
        "idle_snapshot_us",
        started.elapsed().as_secs_f64() * 1e6 / 200.0,
    );
}

/// What the UI thread keeps between frames to diff against.
struct Reader {
    wakes: Wakes,
    directory: Slot<DirectorySnap>,
    directory_seen: u64,
    directory_prev: Arc<DirectorySnap>,
    /// The regions of the change being applied; kept with room, so a
    /// frame allocates nothing.
    changes: Vec<Change>,
    slots: Vec<Slot<SessionSnap>>,
    seen: Vec<u64>,
    /// The generation of the snapshot in `prev`, per slot.
    seen_snap: Vec<u64>,
    prev: Vec<Arc<SessionSnap>>,
    lag_sum: Duration,
    lag_max: Duration,
    lag_count: u32,
    derive_sum: Duration,
    derive_max: Duration,
}

impl Reader {
    fn new(wakes: Wakes, directory: Slot<DirectorySnap>, slots: Vec<Slot<SessionSnap>>) -> Self {
        Self {
            wakes,
            directory_seen: directory.generation(),
            directory_prev: directory.load(),
            directory,
            changes: Vec::with_capacity(1024),
            seen: slots.iter().map(Slot::generation).collect(),
            prev: slots.iter().map(Slot::load).collect(),
            seen_snap: slots.iter().map(|s| s.load().generation).collect(),
            slots,
            lag_sum: Duration::ZERO,
            lag_max: Duration::ZERO,
            lag_count: 0,
            derive_sum: Duration::ZERO,
            derive_max: Duration::ZERO,
        }
    }

    /// One frame of reader work: take the wake, check every watched
    /// slot's generation, and load and diff the ones that changed. Old
    /// snapshots go back to the runtime to be freed.
    fn frame(&mut self, hub: &Hub) -> usize {
        let mut work = usize::from(self.wakes.take());
        let generation = self.directory.generation();
        if generation != self.directory_seen {
            self.directory_seen = generation;
            let next = self.directory.load();
            next.changes_since(
                self.directory_prev.generation,
                &self.directory_prev.rows,
                &mut self.changes,
            );
            for change in &self.changes {
                work += change.new.len() + change.old.len();
            }
            hub.retire(std::mem::replace(&mut self.directory_prev, next));
        }
        for at in 0..self.slots.len() {
            let generation = self.slots[at].generation();
            if generation == self.seen[at] {
                continue;
            }
            self.seen[at] = generation;
            let next = self.slots[at].load();
            next.changes_since(self.seen_snap[at], &self.prev[at].rows, &mut self.changes);
            for change in &self.changes {
                work += change.new.len() + change.old.len();
            }
            self.seen_snap[at] = next.generation;
            self.lag_sum += next.lag;
            self.lag_max = self.lag_max.max(next.lag);
            self.lag_count += 1;
            self.derive_sum += next.derive;
            self.derive_max = self.derive_max.max(next.derive);
            hub.retire(std::mem::replace(&mut self.prev[at], next));
        }
        work
    }
}

/// The UI-side cost while the hub runs 5,000 sessions with 20,000
/// summary changes a second and 8 follows at 12,500 events a second each.
/// A sample is one frame of reader work on this thread, every 8.3 ms for
/// 300 frames; the reader's cost must not grow with the event rate.
pub(super) fn hub_firehose(run: &mut Run) {
    const FRAMES: u32 = 300;
    const FRAME: Duration = Duration::from_micros(8333);
    let firehose = Arc::new(Firehose::new(Params {
        seed: 5,
        sessions: 5000,
        summary_changes_per_sec: 20_000.0,
        replay_events: 5000,
        events_per_sec: 12_500.0,
        ..Params::default()
    }));
    let wakes = Wakes::new(|| {});
    let hub = Hub::new(firehose.clone(), wakes.clone(), Config::default());
    let directory = hub.directory();
    directory.watch(true);
    let keys: Vec<SessionKey> = (0..8).filter_map(|n| firehose.key(n).cloned()).collect();
    let slots: Vec<Slot<SessionSnap>> = keys.iter().map(|key| hub.open(key.clone())).collect();
    for slot in &slots {
        slot.watch(true);
    }
    let deadline = Instant::now() + Duration::from_secs(60);
    while !(directory.load().total == 5000 && slots.iter().all(|s| s.load().status == Status::Live))
    {
        if Instant::now() > deadline {
            hub.shutdown();
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut reader = Reader::new(wakes, directory.clone(), slots.clone());
    let events_before: u64 = slots.iter().map(|s| s.load().events).sum();
    let published_before: u64 =
        directory.generation() + slots.iter().map(Slot::generation).sum::<u64>();
    let started = Instant::now();
    let mut next = started;
    for _ in 0..FRAMES {
        next += FRAME;
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        run.sample(|| reader.frame(&hub));
    }
    let seconds = started.elapsed().as_secs_f64();
    let events: u64 = slots.iter().map(|s| s.load().events).sum::<u64>() - events_before;
    let published: u64 =
        directory.generation() + slots.iter().map(Slot::generation).sum::<u64>() - published_before;
    run.note("events_per_sec", float(events) / seconds);
    run.note("publishes_per_sec", float(published) / seconds);
    run.note(
        "lag_mean_us",
        reader.lag_sum.as_secs_f64() * 1e6 / f64::from(reader.lag_count.max(1)),
    );
    run.note("lag_max_us", reader.lag_max.as_secs_f64() * 1e6);
    // the part of the lag spent deriving rows and building snapshots.
    run.note(
        "derive_mean_us",
        reader.derive_sum.as_secs_f64() * 1e6 / f64::from(reader.lag_count.max(1)),
    );
    run.note("derive_max_us", reader.derive_max.as_secs_f64() * 1e6);
    hub.shutdown();
}

/// Session `long` replays through `heavy`, every other through `light`.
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
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        if session == self.long {
            self.heavy.follow(session, after, cancel, out)
        } else {
            self.light.follow(session, after, cancel, out)
        }
    }

    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        self.light.watch(cancel, out)
    }
}

/// How long another follow's news waits while a 300,000-event replay
/// runs next to it: the property `a_long_replay_yields_between_chunks...`
/// checks by counting, measured here in time. A publish's `lag` holds the
/// pacing interval by design (events wait for the next publish), so a
/// sample is the lag of one publish of the other follow past that
/// interval: what the replay added. The p95 is what a reader sees most of
/// the time and the max, which the gauge reports, is the worst stall.
/// Under load the lags grow and the gauge only warns.
pub(super) fn replay_lag(run: &mut Run) {
    const REPLAY: usize = 300_000;
    let params = |replay_events| Params {
        seed: 9,
        sessions: 4,
        summary_changes_per_sec: 0.0,
        replay_events,
        events_per_sec: 2000.0,
        ..Params::default()
    };
    let (heavy, light) = (Firehose::new(params(REPLAY)), Firehose::new(params(500)));
    let (Some(long), Some(quick)) = (heavy.key(0).cloned(), heavy.key(1).cloned()) else {
        return;
    };
    let source = Arc::new(Mixed {
        long: long.clone(),
        heavy,
        light,
    });
    let config = Config {
        workers: 4,
        publish_interval: Duration::from_millis(8),
        ..Config::default()
    };
    let interval = config.publish_interval;
    let hub = Hub::new(source, Wakes::new(|| {}), config);
    let live = hub.open(quick);
    let deadline = Instant::now() + Duration::from_secs(60);
    while live.load().status != Status::Live {
        if Instant::now() > deadline {
            hub.shutdown();
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let yields = hub.chunk_yields();
    let long_slot = hub.open(long);
    let started = Instant::now();
    let (mut seen, mut max_lag, mut publishes) = (live.generation(), Duration::ZERO, 0u64);
    while long_slot.load().status != Status::Live && started.elapsed() < Duration::from_secs(300) {
        std::thread::sleep(Duration::from_micros(500));
        if live.generation() != seen {
            seen = live.generation();
            let lag = live.load().lag.saturating_sub(interval);
            max_lag = max_lag.max(lag);
            publishes += 1;
            run.record(Sample {
                nanos: u64::try_from(lag.as_nanos()).unwrap_or(u64::MAX),
                ..Sample::default()
            });
        }
    }
    run.note("replay_ms", started.elapsed().as_secs_f64() * 1e3);
    run.note("worst_excess_lag_us", max_lag.as_secs_f64() * 1e6);
    run.note("publishes", float(publishes));
    run.note("yields", float(hub.chunk_yields() - yields));
    hub.shutdown();
}
