//! One followed session: fold, derive, publish.
//!
//! Contract: a follow is one async task. It takes batches of signals,
//! folds persisted events into an owned `Transcript` with `fold_owned`
//! (the fold stays the single authority), applies live frames to
//! `Streamed`, and publishes a [`SessionSnap`]. The transcript records what
//! each fold touched (`Transcript::take_touched`); rows are derived once
//! per publish from those records, so a publish costs what the events
//! touched and a burst costs one derivation.
//!
//! Publication is rate limited: at most once per `publish_interval` while
//! events arrive, at the leading edge when the stream was quiet, and by a
//! timer so the newest state is never held back longer than the interval.
//! A replay publishes once at its end (the `live` frame), or every 50 ms
//! when it runs longer.

use std::sync::Arc;
use std::time::Duration;

use ev_protocol::{Entry, Event, Item, Streamed, Touched, Transcript};
use tokio::sync::mpsc::Receiver;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::pace::Pace;
use crate::row::{EntryIndex, Row, derive};
use crate::slot::Slot;
use crate::source::Signal;
use crate::tree::Tree;

/// How often a replay that runs long publishes.
const REPLAY_INTERVAL: Duration = Duration::from_millis(50);

/// Where a follow's connection stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Connecting,
    /// Connected, receiving the history.
    Replaying,
    Live,
    Lost(Arc<str>),
    Missing,
    Closed,
}

/// Everything a frame needs of one session, immutable.
#[derive(Clone, Debug)]
pub struct SessionSnap {
    pub id: Arc<str>,
    pub rows: Tree<Row>,
    pub status: Status,
    /// The last persisted sequence folded.
    pub seq: u64,
    pub running: bool,
    pub title: Arc<str>,
    /// Persisted events folded.
    pub events: u64,
    /// Time from the oldest unpublished event's arrival to this publish.
    pub lag: Duration,
}

impl SessionSnap {
    /// What `open` returns before the first publish.
    pub fn connecting(id: Arc<str>) -> Self {
        Self {
            id,
            rows: Tree::new(),
            status: Status::Connecting,
            seq: 0,
            running: false,
            title: "".into(),
            events: 0,
            lag: Duration::ZERO,
        }
    }
}

/// The synchronous core of a follow: it folds signals and builds
/// snapshots, with no clock and no task, so tests and perf cases drive it
/// directly.
pub struct Folder {
    id: Arc<str>,
    transcript: Transcript,
    streamed: Streamed,
    rows: Tree<Row>,
    index: EntryIndex,
    status: Status,
    seq: u64,
    events: u64,
    title: Option<Arc<str>>,
    /// Signals arrived since the last snapshot.
    dirty: bool,
    /// The streamed text changed since the last snapshot.
    stream_dirty: bool,
    /// What the fold touched, moved here from the transcript.
    touched: Vec<Touched>,
    /// A status change a reader should see at once.
    urgent: bool,
}

impl Folder {
    /// A folder of an empty session.
    pub fn new(id: Arc<str>) -> Self {
        let mut transcript = Transcript::default();
        transcript.track_changes(true);
        Self {
            id,
            transcript,
            streamed: Streamed::default(),
            rows: Tree::new(),
            index: EntryIndex::default(),
            status: Status::Connecting,
            seq: 0,
            events: 0,
            title: None,
            dirty: false,
            stream_dirty: false,
            touched: Vec::new(),
            urgent: false,
        }
    }

    /// The transcript the fold built.
    pub fn transcript(&self) -> &Transcript {
        &self.transcript
    }

    /// Whether signals arrived since the last snapshot.
    pub fn has_pending(&self) -> bool {
        self.dirty
    }

    /// Whether the history is still arriving.
    pub fn replaying(&self) -> bool {
        matches!(self.status, Status::Connecting | Status::Replaying)
    }

    /// Whether the pending change should be published without waiting
    /// out the interval: the replay ended or the connection changed.
    pub fn urgent(&self) -> bool {
        self.urgent
    }

    /// Folds a batch of signals. The fold is the only authority on what
    /// an event means; spent events are dropped here, on the caller's
    /// thread, which is never the UI's.
    pub fn apply(&mut self, signals: Vec<Signal>) {
        for signal in signals {
            match signal {
                Signal::Connected => {
                    self.status = Status::Replaying;
                    self.dirty = true;
                }
                Signal::Lost(why) => {
                    self.status = Status::Lost(why);
                    self.urgent = true;
                    self.dirty = true;
                }
                Signal::Missing => {
                    self.status = Status::Missing;
                    self.urgent = true;
                    self.dirty = true;
                }
                Signal::Reset => self.reset(),
                Signal::Event(event) => self.event(event),
                Signal::Unreadable(seq, why) => {
                    self.transcript.unreadable(seq, why.to_string());
                    self.seq = self.seq.max(seq);
                    self.dirty = true;
                }
                Signal::KeepAlive => {}
            }
        }
        // what the fold touched is derived at the next snapshot.
        self.transcript.take_touched(&mut self.touched);
        self.index.absorb(&mut self.touched);
    }

    fn reset(&mut self) {
        self.transcript.clear();
        self.touched.clear();
        self.streamed = Streamed::default();
        self.stream_dirty = true;
        self.rows = Tree::new();
        self.index.reset();
        self.status = Status::Replaying;
        self.seq = 0;
        self.events = 0;
        self.title = None;
        self.dirty = true;
    }

    fn event(&mut self, event: Box<Event>) {
        if self.streamed.apply(&event) {
            self.stream_dirty = true;
            self.dirty = true;
        }
        match event.kind.as_str() {
            ev_protocol::TYPE_LIVE => {
                // a replayed `close` already said the session ended.
                if self.status != Status::Closed {
                    self.status = Status::Live;
                }
                self.urgent = true;
                self.dirty = true;
            }
            ev_protocol::TYPE_CLOSE if event.persisted() => {
                // inside a replay the live frame that ends it publishes.
                self.urgent |= self.status == Status::Live;
                self.status = Status::Closed;
            }
            _ => {}
        }
        if event.persisted() {
            self.seq = self.seq.max(event.seq);
            self.events += 1;
            self.dirty = true;
            drop(self.transcript.fold_owned(event));
        }
    }

    /// Derives the rows of what changed and returns a snapshot. `lag` is
    /// how long the oldest event in it waited.
    pub fn snapshot(&mut self, lag: Duration) -> SessionSnap {
        if self.dirty {
            derive(
                &self.transcript,
                &self.streamed,
                self.stream_dirty,
                &mut self.rows,
                &mut self.index,
            );
            self.dirty = false;
            self.stream_dirty = false;
        }
        self.urgent = false;
        if self.title.is_none() {
            self.title = first_prompt(&self.transcript);
        }
        let running = matches!(
            self.transcript.entries.last(),
            Some(Entry::Turn(turn)) if turn.end.is_none()
        );
        SessionSnap {
            id: Arc::clone(&self.id),
            rows: self.rows.clone(),
            status: self.status.clone(),
            seq: self.seq,
            running,
            title: self.title.clone().unwrap_or_else(|| "".into()),
            events: self.events,
            lag,
        }
    }
}

/// The title of a session: its first prompt, as the server titles it.
fn first_prompt(transcript: &Transcript) -> Option<Arc<str>> {
    transcript.entries.iter().find_map(|entry| match entry {
        Entry::Turn(turn) => turn.items.iter().find_map(|item| match item {
            Item::User { text, .. } => Some(ev_protocol::title(text).into()),
            _ => None,
        }),
        _ => None,
    })
}

/// The publishing half of a follow: reads batches until the source ends
/// or `cancel` fires.
pub async fn follow(
    id: Arc<str>,
    mut batches: Receiver<Vec<Signal>>,
    slot: Slot<SessionSnap>,
    cancel: CancellationToken,
    interval: Duration,
) {
    let mut folder = Folder::new(id);
    let mut pace = Pace::new();
    let mut oldest: Option<Instant> = None;
    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            batch = batches.recv() => {
                let Some(batch) = batch else {
                    // the source ended: show what is held.
                    if folder.has_pending() {
                        publish(&mut folder, &slot, &mut oldest);
                    }
                    return;
                };
                let now = Instant::now();
                oldest.get_or_insert(now);
                folder.apply(batch);
                if !folder.has_pending() {
                    continue;
                }
                let wait = if folder.replaying() { REPLAY_INTERVAL } else { interval };
                if pace.changed(now, wait, folder.urgent()) {
                    pace.published(publish(&mut folder, &slot, &mut oldest));
                }
            }
            () = pace.fired() => {
                if folder.has_pending() {
                    pace.published(publish(&mut folder, &slot, &mut oldest));
                }
            }
        }
    }
}

/// Publishes a snapshot and returns when.
fn publish(folder: &mut Folder, slot: &Slot<SessionSnap>, oldest: &mut Option<Instant>) -> Instant {
    let now = Instant::now();
    let lag = oldest.take().map_or(Duration::ZERO, |at| now - at);
    slot.publish(Arc::new(folder.snapshot(lag)));
    now
}
