//! One followed session: fold, derive, publish.
//!
//! Contract: a follow is one async task. It takes batches of signals,
//! folds persisted events into an owned `Transcript` with `fold_owned`
//! (the fold stays the single authority), applies live frames to
//! `Streamed`, and publishes a [`SessionSnap`]. Rows are derived once per
//! publish, from the first entry any batch since the last publish can
//! have touched, so a burst costs one derivation.
//!
//! Publication is rate limited: at most once per `publish_interval` while
//! events arrive, at the leading edge when the stream was quiet, and by a
//! timer so the newest state is never held back longer than the interval.
//! A replay publishes once at its end (the `live` frame), or every 50 ms
//! when it runs longer. Limits: a follow derives rows from the open turn
//! on, so an event that rewrites an older turn (a late fork note) shows
//! only after a `Reset`.

use std::sync::Arc;
use std::time::Duration;

use ev_protocol::{Entry, Event, Item, Streamed, Transcript};
use tokio::sync::mpsc::Receiver;
use tokio::time::{Instant, Sleep};
use tokio_util::sync::CancellationToken;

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
    /// The first entry the signals since the last snapshot can have
    /// touched.
    pending_from: Option<usize>,
    /// A status change a reader should see at once.
    urgent: bool,
}

impl Folder {
    /// A folder of an empty session.
    pub fn new(id: Arc<str>) -> Self {
        Self {
            id,
            transcript: Transcript::default(),
            streamed: Streamed::default(),
            rows: Tree::new(),
            index: EntryIndex::default(),
            status: Status::Connecting,
            seq: 0,
            events: 0,
            title: None,
            pending_from: None,
            urgent: false,
        }
    }

    /// The transcript the fold built.
    pub fn transcript(&self) -> &Transcript {
        &self.transcript
    }

    /// Whether signals arrived since the last snapshot.
    pub fn has_pending(&self) -> bool {
        self.pending_from.is_some()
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

    fn touch(&mut self, from: usize) {
        self.pending_from = Some(self.pending_from.map_or(from, |at| at.min(from)));
    }

    /// Folds a batch of signals. The fold is the only authority on what
    /// an event means; spent events are dropped here, on the caller's
    /// thread, which is never the UI's.
    pub fn apply(&mut self, signals: Vec<Signal>) {
        // the last entry is the only one a persisted event can reopen.
        let from = self.transcript.entries.len().saturating_sub(1);
        for signal in signals {
            match signal {
                Signal::Connected => {
                    self.status = Status::Replaying;
                    self.touch(self.transcript.entries.len());
                }
                Signal::Lost(why) => {
                    self.status = Status::Lost(why);
                    self.urgent = true;
                    self.touch(self.transcript.entries.len());
                }
                Signal::Missing => {
                    self.status = Status::Missing;
                    self.urgent = true;
                    self.touch(self.transcript.entries.len());
                }
                Signal::Reset => self.reset(),
                Signal::Event(event) => self.event(event, from),
                Signal::Unreadable(seq, why) => {
                    self.transcript.unreadable(seq, why.to_string());
                    self.seq = self.seq.max(seq);
                    self.touch(from);
                }
                Signal::KeepAlive => {}
            }
        }
    }

    fn reset(&mut self) {
        self.transcript = Transcript::default();
        self.streamed = Streamed::default();
        self.rows = Tree::new();
        self.index = EntryIndex::default();
        self.status = Status::Replaying;
        self.seq = 0;
        self.events = 0;
        self.title = None;
        self.touch(0);
    }

    fn event(&mut self, event: Box<Event>, from: usize) {
        if self.streamed.apply(&event) {
            self.touch(self.transcript.entries.len());
        }
        match event.kind.as_str() {
            ev_protocol::TYPE_LIVE => {
                // a replayed `close` already said the session ended.
                if self.status != Status::Closed {
                    self.status = Status::Live;
                }
                self.urgent = true;
                self.touch(self.transcript.entries.len());
            }
            ev_protocol::TYPE_CLOSE if event.persisted() => {
                // inside a replay the live frame that ends it publishes.
                self.urgent |= self.status == Status::Live;
                self.status = Status::Closed;
            }
            // these rewrite the setup entry or an earlier turn.
            ev_protocol::TYPE_WORKSPACE_BASE
            | ev_protocol::TYPE_WORKSPACE_READY
            | ev_protocol::TYPE_WORKSPACE_ERROR
            | ev_protocol::TYPE_FORK_CREATED => self.touch(0),
            _ => {}
        }
        if event.persisted() {
            self.seq = self.seq.max(event.seq);
            self.events += 1;
            self.touch(from);
            drop(self.transcript.fold_owned(event));
        }
    }

    /// Derives the rows of what changed and returns a snapshot. `lag` is
    /// how long the oldest event in it waited.
    pub fn snapshot(&mut self, lag: Duration) -> SessionSnap {
        if let Some(from) = self.pending_from.take() {
            derive(
                &self.transcript,
                &self.streamed,
                from,
                &mut self.rows,
                &mut self.index,
            );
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
    let mut last_publish = Instant::now();
    let mut oldest: Option<Instant> = None;
    // parked a year out until a publish is due.
    let timer = tokio::time::sleep_until(Instant::now() + Duration::from_hours(8760));
    tokio::pin!(timer);
    let mut armed = false;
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
                let due = last_publish + wait;
                if folder.urgent() || now >= due {
                    last_publish = publish(&mut folder, &slot, &mut oldest);
                    armed = false;
                } else if !armed {
                    arm(timer.as_mut(), due);
                    armed = true;
                }
            }
            () = &mut timer, if armed => {
                armed = false;
                if folder.has_pending() {
                    last_publish = publish(&mut folder, &slot, &mut oldest);
                }
            }
        }
    }
}

fn arm(timer: std::pin::Pin<&mut Sleep>, at: Instant) {
    timer.reset(at);
}

/// Publishes a snapshot and returns when.
fn publish(folder: &mut Folder, slot: &Slot<SessionSnap>, oldest: &mut Option<Instant>) -> Instant {
    let now = Instant::now();
    let lag = oldest.take().map_or(Duration::ZERO, |at| now - at);
    slot.publish(Arc::new(folder.snapshot(lag)));
    now
}
