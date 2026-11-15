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
//! worker thread against other follows. A replay also derives its rows a
//! chunk at a time, not all at once when it publishes.
//!
//! `lag` is the time from the arrival (at the source) of the oldest event
//! that made unpublished state to the moment the snapshot that shows it is
//! built and about to be published: source delivery to publication, not
//! network to display. It is read after the rows are derived and the
//! snapshot is built, so a slow derivation shows in it. `derive` is the
//! part of that time spent deriving the rows and building the snapshot. A
//! keep-alive changes nothing and starts no clock.
//!
//! A snapshot holds what a frame needs, so the UI never reads a
//! transcript: the pending approval and question, the plan, totals, the
//! controller, the stream gap, the live activity line, the model and
//! effort, the parent session, and `reset_epoch`. Each is an `Arc` or a
//! small `Copy` value that consecutive snapshots share while it does not
//! change; building a snapshot clones no string.
//!
//! A `Reset` (the server no longer has the events after our last
//! sequence) does not blank the feed: the previous rows stay, with status
//! `Replaying`, until the replay's first publish that holds events or its
//! `live` frame; then the rows are derived again from the replay.
//! `closed` is a fact of the session (its journal holds a `close`), not of
//! the connection: a reconnect does not change it, and a reset clears it
//! until the replay says it again.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ev_protocol::{Approval, Entry, Event, Item, Plan, Question, Streamed, Touched, Transcript};
use tokio::sync::mpsc::Receiver;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::directory::SessionKey;
use crate::pace::Pace;
use crate::row::{EntryIndex, Row, RowId, derive};
use crate::slot::Slot;
use crate::source::{Batch, Signal};
use crate::tree::{Change, Tree};

/// How often a replay that runs long publishes.
const REPLAY_INTERVAL: Duration = Duration::from_millis(50);

/// Signals folded, and during a replay derived into rows, between two
/// yields to the runtime. At a replay's 1.5 million events a second this
/// is well under a millisecond of work.
pub const CHUNK: usize = 128;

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

/// What a session has cost and done, for a header: small and `Copy`.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Totals {
    /// Turns started.
    pub turns: u32,
    /// Tokens of the turns that ended.
    pub input_tokens: i64,
    pub output_tokens: i64,
    /// What the turns cost, when the journal records it.
    pub cost_usd: Option<f64>,
}

/// Who controls a session: the client that sends its input and decides
/// its approvals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Controller {
    /// The client's id, empty when none controls the session.
    pub client: Arc<str>,
    /// This client is the controller.
    pub ours: bool,
}

/// Everything a frame needs of one session, immutable.
#[derive(Clone, Debug)]
#[allow(clippy::struct_excessive_bools)] // independent facts a frame reads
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
    /// Time from the arrival (at the source) of the oldest event that made
    /// this snapshot's news to its publication, taken after the snapshot
    /// was built: source delivery to publication, not network to display.
    pub lag: Duration,
    /// Of `lag`, the time spent deriving the rows and building this
    /// snapshot.
    pub derive: Duration,
    /// The tool call that waits for a decision.
    pub approval: Option<Arc<Approval>>,
    /// The questions that wait for an answer, with their options.
    pub question: Option<Arc<Question>>,
    /// What the last successful `plan` call wrote.
    pub plan: Option<Arc<Plan>>,
    pub totals: Totals,
    pub controller: Controller,
    /// A streamed frame was missed: the text stays as it was until the
    /// message replaces it.
    pub gap: bool,
    /// What the server says the session is doing now (a `status` frame).
    pub activity: Arc<str>,
    pub model: Arc<str>,
    pub effort: Arc<str>,
    /// The session that started this one, for a subagent.
    pub parent: Option<Arc<SessionKey>>,
    /// The id of the first row of the newest user message, kept as the
    /// rows are derived so that a reader places the reader's latest
    /// message without walking the feed. `None` while no message has
    /// rows. A `Reset` keeps the previous rows, and this with them, until
    /// the replay shows something.
    pub latest_user_row: Option<RowId>,
    /// Rises by one on every `Reset`: rows and ids may all be new.
    pub reset_epoch: u64,
    /// Counts the snapshots this follow built, so a reader can tell two
    /// apart.
    pub generation: u64,
    /// The row regions that turn the rows of snapshot `prev_generation`
    /// into these: ascending, coalesced, found by the folder as it edited
    /// them. Empty when `full`. Read it through
    /// [`SessionSnap::changes_since`].
    pub changes: Arc<[Change]>,
    /// The snapshot `changes` are relative to.
    pub prev_generation: u64,
    /// The folder has no list: the rows were rebuilt, or more than
    /// [`crate::MAX_REGIONS`] regions changed. A reader diffs.
    pub full: bool,
}

impl SessionSnap {
    /// Puts into `out` the regions that turn `old_rows`, the rows of the
    /// snapshot the reader last applied (generation `seen_generation`),
    /// into these rows. A reader that last applied `prev_generation` gets
    /// the folder's list, copied without allocating while `out` has room;
    /// any other reader, and a `full` snapshot, gets a diff, which is
    /// right after skipped generations. `old_rows` must be the rows of
    /// the snapshot `seen_generation` names.
    pub fn changes_since(&self, seen_generation: u64, old_rows: &Tree<Row>, out: &mut Vec<Change>) {
        if seen_generation == self.generation {
            out.clear();
            return;
        }
        let recorded =
            (!self.full && seen_generation == self.prev_generation).then_some(&*self.changes);
        self.rows.changes_from(old_rows, recorded, Row::same, out);
    }

    /// What `open` returns before the first publish.
    pub fn connecting(id: Arc<str>) -> Self {
        let empty: Arc<str> = "".into();
        Self {
            id,
            rows: Tree::new(),
            status: Status::Connecting,
            closed: false,
            seq: 0,
            running: false,
            title: Arc::clone(&empty),
            events: 0,
            lag: Duration::ZERO,
            derive: Duration::ZERO,
            approval: None,
            question: None,
            plan: None,
            totals: Totals::default(),
            controller: Controller {
                client: Arc::clone(&empty),
                ours: false,
            },
            gap: false,
            activity: Arc::clone(&empty),
            model: Arc::clone(&empty),
            effort: empty,
            parent: None,
            latest_user_row: None,
            reset_epoch: 0,
            generation: 0,
            changes: Arc::from([]),
            prev_generation: 0,
            full: false,
        }
    }
}

/// What happened since the last snapshot.
#[derive(Default)]
#[allow(clippy::struct_excessive_bools)] // independent flags of what a snapshot owes
struct Pending {
    /// Signals arrived that made news.
    news: bool,
    /// The streamed text changed.
    stream: bool,
    /// The transcript or the streamed text changed since the rows were
    /// derived.
    rows: bool,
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
    /// The last snapshot built, what a stale snapshot repeats and what
    /// the shared fields of the next one are compared with.
    shown: Option<SessionSnap>,
    /// The machine of the session, for a parent that names none.
    machine: Arc<str>,
    /// This client's id, to tell whether it controls the session.
    client: Arc<str>,
    controller: Arc<str>,
    activity: Arc<str>,
    reset_epoch: u64,
    /// Counts the snapshots built.
    generation: u64,
    /// How long each snapshot waits before it is built; only a test sets
    /// it, to stand for a slow derivation.
    slow: Duration,
    /// Scratch for the regions `rows` recorded, and the empty list that
    /// snapshots without any share.
    changed: Vec<Change>,
    no_changes: Arc<[Change]>,
}

impl Folder {
    /// A folder of an empty session.
    pub fn new(id: Arc<str>) -> Self {
        Self::for_session(
            &SessionKey {
                machine: "".into(),
                id,
            },
            "".into(),
        )
    }

    /// A folder of the session `key` that `client` follows; `client` is
    /// the id this client sends as `X-Ev-Client`.
    pub fn for_session(key: &SessionKey, client: Arc<str>) -> Self {
        let id = Arc::clone(&key.id);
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
            machine: Arc::clone(&key.machine),
            client,
            controller: "".into(),
            activity: "".into(),
            reset_epoch: 0,
            generation: 0,
            slow: Duration::ZERO,
            changed: Vec::new(),
            no_changes: Arc::from([]),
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
                    self.pending.rows = true;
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
        self.pending.rows = true;
        self.index.reset();
        self.status = Status::Replaying;
        self.closed = false;
        self.seq = 0;
        self.events = 0;
        self.title = None;
        self.reset_epoch += 1;
        self.controller = "".into();
        self.activity = "".into();
        // the previous rows stay until the replay shows something.
        self.stale = true;
        self.pending.urgent = true;
        self.pending.news = true;
    }

    fn event(&mut self, event: Box<Event>) {
        if self.streamed.apply(&event) {
            self.pending.stream = true;
            self.pending.news = true;
            self.pending.rows = true;
        }
        match event.kind.as_str() {
            ev_protocol::TYPE_LIVE => {
                // a live frame replaces the streamed text, not extends it.
                self.index.stream_reset();
                self.status = Status::Live;
                self.pending.urgent = true;
                self.pending.news = true;
                if let Some(live) = &event.live {
                    self.set_activity(&live.status.activity);
                    self.set_controller(&live.controller);
                }
            }
            ev_protocol::TYPE_STATUS => {
                if let Some(status) = &event.status {
                    self.set_activity(&status.activity);
                }
            }
            ev_protocol::TYPE_CONTROL => {
                if let Some(control) = &event.control {
                    self.set_controller(&control.client);
                }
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
            self.pending.rows = true;
            drop(self.transcript.fold_owned(event));
        }
    }

    fn set_activity(&mut self, text: &str) {
        if *self.activity != *text {
            self.activity = text.into();
            self.pending.news = true;
        }
    }

    fn set_controller(&mut self, client: &str) {
        if *self.controller != *client {
            self.controller = client.into();
            self.pending.news = true;
        }
    }

    /// The session that started this one, shared with `prev` while equal.
    fn parent(&self, prev: Option<&Arc<SessionKey>>) -> Option<Arc<SessionKey>> {
        let parent = self.transcript.state.session.parent.as_ref()?;
        let machine = if parent.machine.is_empty() {
            &*self.machine
        } else {
            &*parent.machine
        };
        match prev {
            Some(prev) if *prev.machine == *machine && *prev.id == *parent.session => {
                Some(Arc::clone(prev))
            }
            _ => Some(Arc::new(SessionKey {
                machine: machine.into(),
                id: parent.session.as_str().into(),
            })),
        }
    }

    /// Whether the replay after a reset has shown enough to replace the
    /// previous rows.
    fn replay_ready(&self) -> bool {
        self.events > 0 || self.status == Status::Live
    }

    /// Derives the rows of what changed so far, without publishing: a
    /// long replay does it a chunk at a time, so that no one snapshot
    /// derives the work of a whole replay interval in one go and holds a
    /// worker thread from the other follows.
    pub fn catch_up(&mut self) {
        if !self.stale {
            self.derive_rows();
        }
    }

    fn derive_rows(&mut self) {
        if !self.pending.rows {
            return;
        }
        derive(
            &self.transcript,
            &self.streamed,
            self.pending.stream,
            &mut self.rows,
            &mut self.index,
        );
        self.pending.rows = false;
        self.pending.stream = false;
    }

    /// Makes every snapshot take at least `by` more, as a slow derivation
    /// would. For tests of what a slow snapshot shows in `lag`.
    #[doc(hidden)]
    pub fn slow_snapshots(&mut self, by: Duration) {
        self.slow = by;
    }

    /// Derives the rows of what changed and returns a snapshot. `lag` is
    /// how long the oldest event in it waited, as the caller measured it:
    /// a publisher builds with zero and sets `lag` and `derive` after.
    pub fn snapshot(&mut self, lag: Duration) -> SessionSnap {
        if !self.slow.is_zero() {
            std::thread::sleep(self.slow);
        }
        self.pending.urgent = false;
        if self.stale && !self.replay_ready() {
            // keep showing the previous session, now replaying.
            let mut snap = self
                .shown
                .clone()
                .unwrap_or_else(|| SessionSnap::connecting(Arc::clone(&self.id)));
            snap.status = self.status.clone();
            snap.lag = lag;
            snap.reset_epoch = self.reset_epoch;
            // the rows are the ones shown: nothing changed in them.
            snap.prev_generation = self.generation;
            self.generation += 1;
            snap.generation = self.generation;
            snap.changes = Arc::clone(&self.no_changes);
            snap.full = false;
            self.pending.news = false;
            return snap;
        }
        if self.stale {
            self.stale = false;
            self.rows = Tree::new();
            self.index.reset();
        }
        self.derive_rows();
        self.pending.news = false;
        if self.title.is_none() {
            self.title = first_prompt(&self.transcript);
        }
        let running = matches!(
            self.transcript.entries.last(),
            Some(Entry::Turn(turn)) if turn.end.is_none()
        );
        let prev_generation = self.generation;
        self.generation += 1;
        let full = !self.rows.take_changes(&mut self.changed);
        let changes = if self.changed.is_empty() {
            Arc::clone(&self.no_changes)
        } else {
            Arc::from(&self.changed[..])
        };
        let prev = self.shown.as_ref();
        let state = &self.transcript.state;
        let settings = &state.session.settings;
        let usage = state.usage;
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
            derive: Duration::ZERO,
            approval: shared(
                state.approval.as_ref(),
                prev.and_then(|p| p.approval.as_ref()),
            ),
            question: shared(
                state.question.as_ref(),
                prev.and_then(|p| p.question.as_ref()),
            ),
            plan: shared(state.plan.as_ref(), prev.and_then(|p| p.plan.as_ref())),
            totals: Totals {
                turns: u32::try_from(self.transcript.turn_count()).unwrap_or(u32::MAX),
                input_tokens: usage.input_tokens,
                output_tokens: usage.output_tokens,
                cost_usd: (usage.cost_usd > 0.0).then_some(usage.cost_usd),
            },
            controller: Controller {
                client: Arc::clone(&self.controller),
                ours: !self.client.is_empty() && *self.controller == *self.client,
            },
            gap: self.streamed.gap,
            activity: Arc::clone(&self.activity),
            model: shared_str(&settings.model, prev.map(|p| &p.model)),
            effort: shared_str(&settings.effort, prev.map(|p| &p.effort)),
            parent: self.parent(prev.and_then(|p| p.parent.as_ref())),
            latest_user_row: self.index.latest_user_row(&self.rows),
            reset_epoch: self.reset_epoch,
            generation: self.generation,
            changes,
            prev_generation,
            full,
        };
        self.shown = Some(snap.clone());
        snap
    }
}

/// The `Arc` of `now`: the previous one when it holds an equal value, so
/// consecutive snapshots share it and nothing is cloned.
fn shared<T: PartialEq + Clone>(now: Option<&T>, prev: Option<&Arc<T>>) -> Option<Arc<T>> {
    let now = now?;
    match prev {
        Some(prev) if **prev == *now => Some(Arc::clone(prev)),
        _ => Some(Arc::new(now.clone())),
    }
}

/// The same for a string.
fn shared_str(now: &str, prev: Option<&Arc<str>>) -> Arc<str> {
    match prev {
        Some(prev) if **prev == *now => Arc::clone(prev),
        _ => now.into(),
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

    /// Builds a snapshot and publishes it. The clock of `lag` stops after
    /// the build, immediately before the publish: derivation and the
    /// copies of a snapshot are part of what the news waited for.
    fn publish(&mut self) {
        let started = Instant::now();
        let mut snap = self.folder.snapshot(Duration::ZERO);
        let built = Instant::now();
        snap.derive = built - started;
        snap.lag = self.oldest.take().map_or(Duration::ZERO, |at| built - at);
        self.slot.publish(Arc::new(snap));
        self.pace.published(built);
    }
}

/// The publishing half of a follow: reads batches until the source ends
/// or `cancel` fires.
pub async fn follow(
    folder: Folder,
    batches: Receiver<Batch>,
    slot: Slot<SessionSnap>,
    cancel: CancellationToken,
    interval: Duration,
) {
    let yields = Arc::new(AtomicU64::new(0));
    follow_counting(folder, batches, slot, cancel, interval, yields).await;
}

/// [`follow`], adding to `yields` each time the task gave the worker up
/// between the chunks of a long batch. A test reads it to check that a
/// long replay yields; it changes nothing else.
pub(crate) async fn follow_counting(
    folder: Folder,
    mut batches: Receiver<Batch>,
    slot: Slot<SessionSnap>,
    cancel: CancellationToken,
    interval: Duration,
    yields: Arc<AtomicU64>,
) {
    let mut state = Publisher {
        folder,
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
                    if state.folder.replaying() {
                        state.folder.catch_up();
                    }
                    state.settled(was_pending, received);
                    if rest.len() == 0 {
                        break;
                    }
                    // other follows run between chunks.
                    yields.fetch_add(1, Ordering::Relaxed);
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
