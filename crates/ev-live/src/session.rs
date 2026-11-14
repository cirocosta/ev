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
//! when it runs longer. A batch of more than [`CHUNK`] signals is folded
//! in chunks with a yield between them, so a long replay does not hold a
//! worker thread against other follows.
//!
//! `lag` is the time from the arrival (at the source) of the oldest event
//! that made unpublished state to the publish that shows it. A keep-alive
//! changes nothing and starts no clock.
//!
//! A `Reset` (the server no longer has the events after our last
//! sequence) does not blank the feed: the previous rows stay, with status
//! `Replaying`, until the replay's first publish that holds events or its
//! `live` frame; then the rows are derived again from the replay.
//! `closed` is a fact of the session (its journal holds a `close`), not of
//! the connection: a reconnect does not change it, and a reset clears it
//! until the replay says it again.

use std::sync::Arc;
use std::time::Duration;

use ev_protocol::{Entry, Event, Item, Streamed, Touched, Transcript};
use tokio::sync::mpsc::Receiver;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::pace::Pace;
use crate::row::{EntryIndex, Row, derive};
use crate::slot::Slot;
use crate::source::{Batch, Signal};
use crate::tree::Tree;

/// How often a replay that runs long publishes.
const REPLAY_INTERVAL: Duration = Duration::from_millis(50);

/// Signals folded between two yields to the runtime. At a replay's
/// 2.5 million events a second this is under a millisecond of work.
pub const CHUNK: usize = 2048;

/// Where a follow's connection stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Connecting,
    /// Connected, receiving the history.
    Replaying,
    Live,
    Lost(Arc<str>),
    Missing,
}

/// Everything a frame needs of one session, immutable.
#[derive(Clone, Debug)]
pub struct SessionSnap {
    pub id: Arc<str>,
    pub rows: Tree<Row>,
    pub status: Status,
    /// The session's journal holds a `close`; separate from `status`.
    pub closed: bool,
    /// The last persisted sequence folded.
    pub seq: u64,
    pub running: bool,
    pub title: Arc<str>,
    /// Persisted events folded.
    pub events: u64,
    /// Time from the arrival of the oldest event that made this
    /// snapshot's news to this publish.
    pub lag: Duration,
}

impl SessionSnap {
    /// What `open` returns before the first publish.
    pub fn connecting(id: Arc<str>) -> Self {
        Self {
            id,
            rows: Tree::new(),
            status: Status::Connecting,
            closed: false,
            seq: 0,
            running: false,
            title: "".into(),
            events: 0,
            lag: Duration::ZERO,
        }
    }
}

/// What happened since the last snapshot.
#[derive(Default)]
struct Pending {
    /// Signals arrived that made news.
    news: bool,
    /// The streamed text changed.
    stream: bool,
    /// A change a reader should see at once: a status change, the end of
    /// a replay.
    urgent: bool,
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
    closed: bool,
    seq: u64,
    events: u64,
    title: Option<Arc<str>>,
    pending: Pending,
    /// What the fold touched, moved here from the transcript.
    touched: Vec<Touched>,
    /// A reset happened and its replay has not produced its first
    /// publish: `rows` and `shown` are still the previous session state.
    stale: bool,
    /// The last snapshot built, what a stale snapshot repeats.
    shown: Option<SessionSnap>,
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
            closed: false,
            seq: 0,
            events: 0,
            title: None,
            pending: Pending::default(),
            touched: Vec::new(),
            stale: false,
            shown: None,
        }
    }

    /// The transcript the fold built.
    pub fn transcript(&self) -> &Transcript {
        &self.transcript
    }

    /// Whether signals arrived since the last snapshot that made news.
    pub fn has_pending(&self) -> bool {
        self.pending.news
    }

    /// Whether the history is still arriving.
    pub fn replaying(&self) -> bool {
        matches!(self.status, Status::Connecting | Status::Replaying)
    }

    /// Whether the pending change should be published without waiting
    /// out the interval: the replay ended or the connection changed.
    pub fn urgent(&self) -> bool {
        self.pending.urgent
    }

    fn set_status(&mut self, status: Status, urgent: bool) {
        if self.status != status {
            self.status = status;
            self.pending.urgent |= urgent;
            self.pending.news = true;
        }
    }

    /// Folds signals. The fold is the only authority on what an event
    /// means; spent events are dropped here, on the caller's thread, which
    /// is never the UI's.
    pub fn apply(&mut self, signals: impl IntoIterator<Item = Signal>) {
        for signal in signals {
            match signal {
                Signal::Connected => self.set_status(Status::Replaying, false),
                Signal::Lost(why) => self.set_status(Status::Lost(why), true),
                Signal::Missing => self.set_status(Status::Missing, true),
                Signal::Reset => self.reset(),
                Signal::Event(event) => self.event(event),
                Signal::Unreadable(seq, why) => {
                    self.transcript.unreadable(seq, why.to_string());
                    self.seq = self.seq.max(seq);
                    self.pending.news = true;
                }
                Signal::KeepAlive => {}
            }
        }
        // what the fold touched is derived at the next snapshot.
        self.transcript.take_touched(&mut self.touched);
        if self.stale {
            // the index describes the previous session: the replay's rows
            // are derived whole when it first shows.
            self.touched.clear();
        } else {
            self.index.absorb(&mut self.touched);
        }
    }

    fn reset(&mut self) {
        self.transcript.clear();
        self.touched.clear();
        self.streamed = Streamed::default();
        self.pending.stream = true;
        self.index.reset();
        self.status = Status::Replaying;
        self.closed = false;
        self.seq = 0;
        self.events = 0;
        self.title = None;
        // the previous rows stay until the replay shows something.
        self.stale = true;
        self.pending.urgent = true;
        self.pending.news = true;
    }

    fn event(&mut self, event: Box<Event>) {
        if self.streamed.apply(&event) {
            self.pending.stream = true;
            self.pending.news = true;
        }
        match event.kind.as_str() {
            ev_protocol::TYPE_LIVE => {
                self.status = Status::Live;
                self.pending.urgent = true;
                self.pending.news = true;
            }
            ev_protocol::TYPE_CLOSE if event.persisted() => {
                // inside a replay the live frame that ends it publishes.
                self.pending.urgent |= self.status == Status::Live;
                self.closed = true;
            }
            _ => {}
        }
        if event.persisted() {
            self.seq = self.seq.max(event.seq);
            self.events += 1;
            self.pending.news = true;
            drop(self.transcript.fold_owned(event));
        }
    }

    /// Whether the replay after a reset has shown enough to replace the
    /// previous rows.
    fn replay_ready(&self) -> bool {
        self.events > 0 || self.status == Status::Live
    }

    /// Derives the rows of what changed and returns a snapshot. `lag` is
    /// how long the oldest event in it waited.
    pub fn snapshot(&mut self, lag: Duration) -> SessionSnap {
        self.pending.urgent = false;
        if self.stale && !self.replay_ready() {
            // keep showing the previous session, now replaying.
            let mut snap = self
                .shown
                .clone()
                .unwrap_or_else(|| SessionSnap::connecting(Arc::clone(&self.id)));
            snap.status = self.status.clone();
            snap.lag = lag;
            self.pending.news = false;
            return snap;
        }
        if self.stale {
            self.stale = false;
            self.rows = Tree::new();
            self.index.reset();
        }
        if self.pending.news {
            derive(
                &self.transcript,
                &self.streamed,
                self.pending.stream,
                &mut self.rows,
                &mut self.index,
            );
            self.pending.news = false;
            self.pending.stream = false;
        }
        if self.title.is_none() {
            self.title = first_prompt(&self.transcript);
        }
        let running = matches!(
            self.transcript.entries.last(),
            Some(Entry::Turn(turn)) if turn.end.is_none()
        );
        let snap = SessionSnap {
            id: Arc::clone(&self.id),
            rows: self.rows.clone(),
            status: self.status.clone(),
            closed: self.closed,
            seq: self.seq,
            running,
            title: self.title.clone().unwrap_or_else(|| "".into()),
            events: self.events,
            lag,
        };
        self.shown = Some(snap.clone());
        snap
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

/// The state of one follow task: the folder, the clock that paces its
/// publishes, and when the news it holds first arrived.
struct Publisher {
    folder: Folder,
    slot: Slot<SessionSnap>,
    pace: Pace,
    interval: Duration,
    /// Arrival of the oldest event that made the unpublished state.
    oldest: Option<Instant>,
}

impl Publisher {
    /// Called after signals that arrived at `received` were folded;
    /// `was_pending` says whether state was unpublished before them.
    fn settled(&mut self, was_pending: bool, received: Instant) {
        if !self.folder.has_pending() {
            return;
        }
        if !was_pending {
            self.oldest.get_or_insert(received);
        }
        let wait = if self.folder.replaying() {
            REPLAY_INTERVAL
        } else {
            self.interval
        };
        if self
            .pace
            .changed(Instant::now(), wait, self.folder.urgent())
        {
            self.publish();
        }
    }

    /// Publishes a snapshot and records when.
    fn publish(&mut self) {
        let now = Instant::now();
        let lag = self.oldest.take().map_or(Duration::ZERO, |at| now - at);
        self.slot.publish(Arc::new(self.folder.snapshot(lag)));
        self.pace.published(now);
    }
}

/// The publishing half of a follow: reads batches until the source ends
/// or `cancel` fires.
pub async fn follow(
    id: Arc<str>,
    mut batches: Receiver<Batch>,
    slot: Slot<SessionSnap>,
    cancel: CancellationToken,
    interval: Duration,
) {
    let mut state = Publisher {
        folder: Folder::new(id),
        slot,
        pace: Pace::new(),
        interval,
        oldest: None,
    };
    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            batch = batches.recv() => {
                let Some(Batch { signals, received }) = batch else {
                    // the source ended: show what is held.
                    if state.folder.has_pending() {
                        state.publish();
                    }
                    return;
                };
                let mut rest = signals.into_iter();
                loop {
                    let was_pending = state.folder.has_pending();
                    state.folder.apply(rest.by_ref().take(CHUNK));
                    state.settled(was_pending, received);
                    if rest.len() == 0 {
                        break;
                    }
                    // other follows run between chunks.
                    tokio::task::yield_now().await;
                }
            }
            () = state.pace.fired() => {
                if state.folder.has_pending() {
                    state.publish();
                }
            }
        }
    }
}
