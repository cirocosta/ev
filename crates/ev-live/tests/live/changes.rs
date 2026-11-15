//! The change lists snapshots carry: applying them to the rows a reader
//! has gives the new rows exactly, for the directory under random update
//! rounds and for sessions under every fixture replayed event by event
//! and under the rich firehose; a reader that skipped generations falls
//! back to a diff and still gets there.

use std::sync::Arc;
use std::time::Duration;

use ev_live::{
    Change, Directory, DirectorySnap, Firehose, Folder, Params, Row, SessionKey, SessionSnap,
    Signal, Source, Summary, SummaryChange, Tree,
};
use ev_protocol::Event;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// A reader's copy of a list, kept the way a UI keeps it: by applying
/// changes, never by rereading the snapshot.
fn apply<T: Clone>(old: &[T], new: &Tree<T>, changes: &[Change]) -> Vec<T> {
    let mut out = Vec::with_capacity(new.len());
    let mut at = 0;
    for change in changes {
        assert!(
            change.old.start >= at,
            "ascending and disjoint: {changes:?}"
        );
        assert!(
            !(change.old.is_empty() && change.new.is_empty()),
            "no empty change: {changes:?}"
        );
        out.extend_from_slice(&old[at..change.old.start]);
        assert_eq!(out.len(), change.new.start, "{changes:?}");
        out.extend(new.range(change.new.clone()).cloned());
        assert_eq!(out.len(), change.new.end, "{changes:?}");
        at = change.old.end;
    }
    out.extend_from_slice(&old[at..]);
    out
}

/// How a read got its list.
#[derive(Default)]
struct Served {
    recorded: usize,
    diffed: usize,
}

struct SessionReader {
    seen: u64,
    rows: Tree<Row>,
    model: Vec<Row>,
    out: Vec<Change>,
    served: Served,
}

impl SessionReader {
    fn new() -> Self {
        Self {
            seen: 0,
            rows: Tree::new(),
            model: Vec::new(),
            out: Vec::with_capacity(512),
            served: Served::default(),
        }
    }

    fn read(&mut self, snap: &SessionSnap) {
        if self.seen == snap.prev_generation && !snap.full {
            self.served.recorded += 1;
        } else {
            self.served.diffed += 1;
        }
        snap.changes_since(self.seen, &self.rows, &mut self.out);
        self.model = apply(&self.model, &snap.rows, &self.out);
        assert_eq!(self.model.len(), snap.rows.len(), "{:?}", self.out);
        for (at, (got, want)) in self.model.iter().zip(&snap.rows).enumerate() {
            assert!(got.same(want), "row {at} differs after {:?}", self.out);
        }
        self.seen = snap.generation;
        self.rows = snap.rows.clone();
    }
}

fn fixtures() -> Vec<(String, Vec<Event>)> {
    let dir = format!(
        "{}/../ev-protocol/tests/fixtures",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut found: Vec<_> = std::fs::read_dir(dir)
        .expect("fixtures")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .collect();
    found.sort();
    found
        .into_iter()
        .map(|path| {
            let events = std::fs::read_to_string(&path)
                .expect("fixture")
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(|l| serde_json::from_str(l).expect("event"))
                .collect();
            (
                path.file_stem().expect("stem").to_string_lossy().into(),
                events,
            )
        })
        .collect()
}

#[test]
fn every_fixture_replayed_event_by_event_is_reproduced_by_its_changes() {
    let mut total = Served::default();
    for (name, events) in fixtures() {
        let mut folder = Folder::new(name.as_str().into());
        let mut reader = SessionReader::new();
        for event in events {
            folder.apply([Signal::Event(Box::new(event))]);
            reader.read(&folder.snapshot(Duration::ZERO));
        }
        total.recorded += reader.served.recorded;
        total.diffed += reader.served.diffed;
    }
    // the first snapshot of each is a rebuild; the rest are the folder's.
    assert!(
        total.recorded > 10 * total.diffed,
        "{} vs {}",
        total.recorded,
        total.diffed
    );
}

#[test]
fn a_reader_that_skips_generations_falls_back_to_a_diff_and_still_reproduces() {
    for (name, events) in fixtures() {
        let mut folder = Folder::new(name.as_str().into());
        let mut reader = SessionReader::new();
        for (n, event) in events.into_iter().enumerate() {
            folder.apply([Signal::Event(Box::new(event))]);
            let snap = folder.snapshot(Duration::ZERO);
            // it looks at every third snapshot only.
            if n % 3 == 2 {
                reader.read(&snap);
            }
        }
        assert!(reader.served.diffed > 0, "{name}");
    }
}

#[test]
fn a_reader_that_already_has_the_snapshot_gets_nothing() {
    let (_, events) = fixtures().remove(0);
    let mut folder = Folder::new("s".into());
    folder.apply(events.into_iter().map(|e| Signal::Event(Box::new(e))));
    let snap = folder.snapshot(Duration::ZERO);
    let mut out = vec![Change {
        old: 0..1,
        new: 0..1,
    }];
    snap.changes_since(snap.generation, &snap.rows, &mut out);
    assert_eq!(out.len(), 0);
}

#[test]
fn a_reset_is_a_rebuild_the_reader_diffs() {
    let (_, events) = fixtures().remove(0);
    let mut folder = Folder::new("s".into());
    let mut reader = SessionReader::new();
    folder.apply(events.iter().cloned().map(|e| Signal::Event(Box::new(e))));
    reader.read(&folder.snapshot(Duration::ZERO));
    folder.apply([Signal::Reset]);
    folder.apply(
        events
            .iter()
            .take(3)
            .cloned()
            .map(|e| Signal::Event(Box::new(e))),
    );
    let snap = folder.snapshot(Duration::ZERO);
    assert!(snap.full, "rows were rebuilt");
    assert!(snap.changes.is_empty());
    reader.read(&snap);
    // after the rebuild the folder's own lists are good again.
    folder.apply(
        events
            .iter()
            .skip(3)
            .take(2)
            .cloned()
            .map(|e| Signal::Event(Box::new(e))),
    );
    let snap = folder.snapshot(Duration::ZERO);
    assert!(!snap.full);
    reader.read(&snap);
}

/// Every snapshot a firehose session makes, replayed and then live, with
/// a snapshot after each batch of signals and after every few signals.
#[tokio::test(start_paused = true)]
async fn the_rich_firehose_is_reproduced_by_its_changes() {
    let firehose = Firehose::new(Params {
        seed: 21,
        sessions: 4,
        summary_changes_per_sec: 0.0,
        replay_events: 3000,
        events_per_sec: 1000.0,
        ..Params::default()
    });
    let key = firehose.key(1).expect("key").clone();
    let (tx, mut rx) = mpsc::channel(8);
    let cancel = CancellationToken::new();
    let task = tokio::spawn(firehose.follow(key.clone(), 0, cancel.clone(), tx));
    let (mut batched, mut sliced) = (
        Folder::for_session(&key, "".into()),
        Folder::for_session(&key, "".into()),
    );
    let (mut by_batch, mut by_slice) = (SessionReader::new(), SessionReader::new());
    let mut rounds = 0_u32;
    while rounds < 400 {
        let Some(batch) = rx.recv().await else { break };
        rounds += 1;
        batched.apply(batch.signals.clone());
        by_batch.read(&batched.snapshot(Duration::ZERO));
        for slice in batch.signals.chunks(5) {
            sliced.apply(slice.to_vec());
            by_slice.read(&sliced.snapshot(Duration::ZERO));
        }
    }
    cancel.cancel();
    task.await.expect("task");
    assert!(rounds > 300, "{rounds} rounds");
    for served in [&by_batch.served, &by_slice.served] {
        assert!(
            served.recorded > 4 * served.diffed,
            "{} vs {}",
            served.recorded,
            served.diffed
        );
    }
    assert!(by_batch.model.len() > 100, "rows: {}", by_batch.model.len());
}

fn summaries(n: usize) -> Vec<Summary> {
    let machine: Arc<str> = "alpha".into();
    let mut all = Firehose::new(Params {
        seed: 3,
        sessions: n,
        ..Params::default()
    })
    .summaries();
    for summary in &mut all {
        summary.key.machine = Arc::clone(&machine);
        if let Some(parent) = &mut summary.parent {
            parent.machine = Arc::clone(&machine);
        }
    }
    all
}

/// xorshift64*: a seeded source, so a failure replays.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        let x = self.0.wrapping_mul(0x2545_f491_4f6c_dd1d);
        usize::try_from(x % n as u64).expect("small")
    }
}

struct DirectoryReader {
    seen: u64,
    rows: Tree<Arc<Summary>>,
    model: Vec<Arc<Summary>>,
    out: Vec<Change>,
    served: Served,
}

impl DirectoryReader {
    fn read(&mut self, snap: &DirectorySnap) {
        if self.seen == snap.prev_generation && !snap.full {
            self.served.recorded += 1;
        } else {
            self.served.diffed += 1;
        }
        snap.changes_since(self.seen, &self.rows, &mut self.out);
        self.model = apply(&self.model, &snap.rows, &self.out);
        assert_eq!(self.model.len(), snap.rows.len(), "{:?}", self.out);
        for (at, (got, want)) in self.model.iter().zip(&snap.rows).enumerate() {
            assert!(
                Arc::ptr_eq(got, want),
                "row {at} differs after {:?}",
                self.out
            );
        }
        self.seen = snap.generation;
        self.rows = snap.rows.clone();
    }
}

#[test]
fn the_directory_under_random_update_rounds_is_reproduced_by_its_changes() {
    let all = summaries(900);
    let machine: Arc<str> = "alpha".into();
    let mut directory = Directory::new();
    directory.relist(&machine, &all[..700]);
    let mut reader = DirectoryReader {
        seen: 0,
        rows: Tree::new(),
        model: Vec::new(),
        out: Vec::with_capacity(512),
        served: Served::default(),
    };
    reader.read(&directory.snapshot());
    let mut rng = Rng(0x5eed);
    let mut listing = all.clone();
    let mut skipped = 0;
    for round in 0..300 {
        let mut batch = Vec::new();
        for _ in 0..=rng.below(12) {
            let at = rng.below(900);
            if rng.below(10) == 0 {
                batch.push(SummaryChange::Remove(SessionKey::clone(&listing[at].key)));
            } else {
                let summary = &mut listing[at];
                summary.updated_ms += 1 + i64::try_from(rng.below(5000)).expect("small");
                summary.title = format!("t{round}-{at}").into();
                batch.push(SummaryChange::Upsert(summary.clone()));
            }
        }
        directory.apply(&batch);
        let snap = directory.snapshot();
        // a reader that looks at every fifth snapshot skips generations.
        if round % 5 == 4 {
            skipped += 1;
            reader.read(&snap);
        }
    }
    assert!(skipped > 0);
    assert!(reader.served.diffed > 0, "skipped generations diff");

    // a reader that never skips is served from the list.
    let mut every = DirectoryReader {
        seen: directory.snapshot().generation,
        rows: directory.rows(),
        model: directory.rows().iter().cloned().collect(),
        out: Vec::with_capacity(512),
        served: Served::default(),
    };
    for round in 0..300 {
        let mut batch = Vec::new();
        for _ in 0..=rng.below(12) {
            let at = rng.below(900);
            let summary = &mut listing[at];
            summary.updated_ms += 1 + i64::try_from(rng.below(5000)).expect("small");
            summary.title = format!("u{round}-{at}").into();
            batch.push(SummaryChange::Upsert(summary.clone()));
        }
        directory.apply(&batch);
        every.read(&directory.snapshot());
    }
    assert!(
        every.served.recorded > 9 * every.served.diffed,
        "{} vs {}",
        every.served.recorded,
        every.served.diffed
    );

    // a relist that changes most of the directory is a rebuild or too
    // long a list: the reader diffs, and it is still right.
    for summary in &mut listing {
        summary.updated_ms += 7;
    }
    directory.relist(&machine, &listing);
    let snap = directory.snapshot();
    assert!(snap.full || snap.changes.len() <= ev_live::MAX_REGIONS);
    every.read(&snap);
}
