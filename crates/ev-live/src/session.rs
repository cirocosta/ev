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
//! Each completed source chunk lets up to four queued local actions run
//! in order. A query reads the folded prefix, and local mutations share
//! the same publication cadence.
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
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ev_protocol::{Approval, Entry, Event, Item, Plan, Question, Streamed, Touched, Transcript};
use rustc_hash::FxHashMap;
use tokio::sync::mpsc::{Receiver, UnboundedReceiver, UnboundedSender};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::changes::{EditLog, Edits};
use crate::directory::SessionKey;
use crate::facts::SessionFacts;
use crate::facts::{shared, shared_str};
use crate::hub::ChildHandle;
use crate::pace::Pace;
use crate::request::{RequestError, SubmitMode};
use crate::row::{EntryIndex, Row, RowId, derive};
use crate::slot::Slot;
use crate::source::{Batch, Signal};
use crate::summary::{CallAt, SessionSummary, Summarizer};
use crate::timeline::control::{
    Activation, Control as TimelineControl, Pending as TimelinePending,
};
use crate::tree::{Change, Tree};

pub(crate) mod captions;
mod inline;
#[cfg(all(test, feature = "probe"))]
mod replay_tests;

pub use inline::ChildAction;

/// How often a replay that runs long publishes.
const REPLAY_INTERVAL: Duration = Duration::from_millis(50);

/// Signals folded, and during a replay derived into rows, between two
/// yields to the runtime. At a replay's 1.5 million events a second this
/// is well under a millisecond of work.
pub const CHUNK: usize = 128;

/// Bound local work even when both queues stay ready.
const LOCALS_PER_CHUNK: usize = 4;

/// Where a follow's connection stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Connecting,
    /// Connected, receiving the history.
    Replaying,
    Live,
    Lost(Arc<str>),
    Missing,
    /// The session is missing, with the original server refusal.
    MissingReason(Arc<str>),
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

/// An input that has not run yet: one the server queued for a turn, or
/// one this client sent that the server has not recorded.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // independent facts a row reads
pub struct PendingInput {
    /// The input's id, which `Command::Discard` names.
    pub id: Arc<str>,
    /// The first lines of what the input says (at most [`LINES`] lines
    /// and [`LABEL_BYTES`] bytes, cut with `...`); a compaction request
    /// reads `/compact`, a voice delegation what the person said, and an
    /// input of images only their count.
    pub text: Arc<str>,
    pub mode: SubmitMode,
    /// The journal recorded this input as a Live Voice delegation.
    pub from_voice: bool,
    /// This client sent it: the hub saw its `Command::Submit`.
    pub mine: bool,
    /// The server recorded it (it is in the session's queue). A row that
    /// is not recorded yet shows as "Sending" and cannot be discarded.
    pub recorded: bool,
    /// A `Command::Discard` of it is on its way. The row stays until the
    /// server's `discard` event arrives.
    pub removing: bool,
    /// The send ended in a failure that can only arise after the server
    /// may have recorded the input (the plan handoff after a cut): the
    /// row stays, not recorded, until the events say what became of it
    /// or the same input is sent again.
    pub uncertain: bool,
    /// The feed already shows it, as the message the session was started
    /// with.
    pub opening: bool,
}

/// Lines of an input a [`PendingInput`] keeps.
pub const LINES: usize = 3;
/// Bytes of an input a [`PendingInput`] keeps.
pub const LABEL_BYTES: usize = 240;
/// Inputs this client sent that a folder follows at once.
const OWN: usize = 64;

/// Something the hub knows of this client's own commands that a
/// transcript cannot: the follow takes it into the snapshot.
pub(crate) enum Local {
    /// An input was submitted.
    Sent {
        id: String,
        text: String,
        mode: SubmitMode,
    },
    /// The submit failed: the server holds no such input.
    Unsent(String),
    /// The submit failed in a way that leaves it open whether the server
    /// holds the input: it stays, marked.
    Unconfirmed(String),
    /// A discard of the input was sent.
    Removing(String),
    /// The discard failed: the input stays.
    Kept(String),
    /// A question about the session (see `query`): the follow runs it
    /// against its folder, between source chunks.
    Ask(Box<dyn FnOnce(&Folder) + Send>),
    Captions {
        epoch: u64,
        inbox: Arc<captions::Inbox>,
        owner: Option<crate::DirectoryRoute>,
        valid: tokio_util::sync::CancellationToken,
    },
    /// Show or hide the child under a `Child` row (see `inline`).
    Inline { call: RowId, open: bool },
    /// The call index got its first watcher (`true`) or lost its last.
    WatchCalls(bool),
    /// The edits got their first watcher (`true`) or lost their last.
    WatchEdits(bool),
    /// The session's last tab closed: its children are released.
    Release,
    /// A child the follow watches published a snapshot.
    ChildChanged(SessionKey),
    /// The message this client starts the session with, before the journal
    /// has it, or that it will not be sent after all.
    Opening(Option<Arc<str>>),
}

/// An input this client sent.
struct Own {
    id: Arc<str>,
    text: Arc<str>,
    mode: SubmitMode,
    uncertain: bool,
}

/// Everything a frame needs of one session, immutable.
#[derive(Clone, Debug)]
#[allow(clippy::struct_excessive_bools)] // independent facts a frame reads
pub struct SessionSnap {
    pub id: Arc<str>,
    pub rows: Tree<Row>,
    pub status: Status,
    pub(crate) follow_origin: Option<Arc<crate::DirectoryRoute>>,
    pub(crate) incarnation: Option<Arc<str>>,
    pub lineage: Option<Arc<str>>,
    /// The session's journal holds a `close`; separate from `status`.
    pub closed: bool,
    /// The last persisted sequence folded.
    pub seq: u64,
    pub(crate) fork_seq: Option<u64>,
    pub running: bool,
    /// Open turn from the authoritative fold, not retained replay rows.
    pub open_turn: Option<Arc<str>>,
    /// The running turn executes a shell command, not a model.
    pub human_shell_running: bool,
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
    /// the exact root row of this pending approval. none when closed,
    /// when retained rows await a reset replay, or no derived row matches.
    /// inlined child rows never become this target.
    pub approval_row: Option<RowId>,
    /// The questions that wait for an answer, with their options.
    pub question: Option<Arc<Question>>,
    /// the exact root row of this pending question, with the same
    /// validity rules as `approval_row`.
    pub question_row: Option<RowId>,
    /// Nonblocking question cards that wait for the reader: open, or with
    /// a delivery to resume. Their rows say which.
    pub questions_waiting: usize,
    /// What the last successful `plan` call wrote.
    pub plan: Option<Arc<Plan>>,
    pub totals: Totals,
    /// The slow facts of the session: provider, permissions, goal, label,
    /// skills, and the inputs of its state line. Shared while no
    /// persisted event arrived.
    pub facts: Arc<SessionFacts>,
    /// Where the time went, the tools used, the files touched and the
    /// children: see [`crate::summary`]. Shared until a new one is
    /// computed, which a long open turn lags behind.
    pub summary: Arc<SessionSummary>,
    /// The session's file edits and subagent calls while someone watches
    /// them ([`Hub::watch_changes`](crate::Hub::watch_changes)), shared
    /// with the last snapshot while they do not change; unwatched, none
    /// (`watched` false).
    pub edits: Arc<Edits>,
    /// The session's spans while a timeline watches them
    /// ([`Hub::watch_timeline`](crate::Hub::watch_timeline)), shared with
    /// the last snapshot while they do not change; unwatched, none.
    pub timeline: Arc<crate::timeline::SessionTimeline>,
    /// Preserved with carried spans; only a current derivation stamps this.
    pub timeline_provenance: Option<crate::timeline::TimelineProvenance>,
    pub controller: Controller,
    /// The inputs that have not run yet, the server's queue first (oldest
    /// first), then this client's inputs the server has not recorded.
    /// Shared between snapshots while unchanged.
    pub pending: Arc<[PendingInput]>,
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

#[cfg(feature = "probe")]
thread_local! {
    static DIFFS_HERE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many times the calling thread asked a snapshot for its changes
/// since another ([`SessionSnap::changes_since`], a tree diff unless the
/// publisher recorded them). A test reads it on the window's thread.
#[cfg(feature = "probe")]
pub fn diffs_here() -> u64 {
    DIFFS_HERE.with(std::cell::Cell::get)
}

impl SessionSnap {
    /// Whether two snapshots came from the same session and machine registration.
    /// A match alone does not authorize a write to a legacy or retired source.
    pub fn same_source(&self, other: &Self) -> bool {
        self.id == other.id
            && self.incarnation == other.incarnation
            && self.follow_origin == other.follow_origin
    }

    /// The incarnation of an open session on the current live follow.
    /// Use this to filter saved references before acquiring a write binding.
    pub fn live_incarnation(&self) -> Option<&str> {
        self.current_origin()?;
        self.incarnation.as_deref().filter(|s| !s.trim().is_empty())
    }

    /// Journal identity for read-only requests, including closed sessions.
    pub fn transcript_owner(&self) -> Option<(&str, &crate::DirectoryRoute)> {
        let incarnation = self
            .incarnation
            .as_deref()
            .filter(|id| !id.trim().is_empty())?;
        let route = self
            .follow_origin
            .as_deref()
            .filter(|route| route.is_current())?;
        Some((incarnation, route))
    }

    /// The route that supplied the journal, including a retired route.
    pub fn image_origin(&self) -> Option<&crate::DirectoryRoute> {
        self.follow_origin.as_deref()
    }

    /// The endpoint of the live session displayed by this snapshot.
    pub fn voice_origin(&self) -> Option<&crate::DirectoryRoute> {
        self.current_origin()
    }

    fn current_origin(&self) -> Option<&crate::DirectoryRoute> {
        if self.closed || self.status != Status::Live {
            return None;
        }
        self.follow_origin
            .as_deref()
            .filter(|origin| origin.is_current())
    }

    /// Latest recorded user or assistant message in this session's journal.
    /// Streaming text and tool results are not fork boundaries for the composer.
    pub fn fork_seq(&self) -> Option<u64> {
        self.fork_seq
    }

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
        #[cfg(feature = "probe")]
        DIFFS_HERE.with(|count| count.set(count.get() + 1));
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
            follow_origin: None,
            incarnation: None,
            lineage: None,
            closed: false,
            seq: 0,
            fork_seq: None,
            running: false,
            open_turn: None,
            human_shell_running: false,
            title: Arc::clone(&empty),
            events: 0,
            lag: Duration::ZERO,
            derive: Duration::ZERO,
            approval: None,
            approval_row: None,
            question: None,
            question_row: None,
            questions_waiting: 0,
            plan: None,
            totals: Totals::default(),
            facts: Arc::default(),
            summary: Arc::default(),
            edits: crate::changes::unwatched(),
            timeline: crate::timeline::unwatched(),
            timeline_provenance: None,
            controller: Controller {
                client: Arc::clone(&empty),
                ours: false,
            },
            pending: Arc::from([]),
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
    captions: captions::Captions,
    rows: Tree<Row>,
    index: EntryIndex,
    status: Status,
    follow_origin: Option<Arc<crate::DirectoryRoute>>,
    lineage: Option<Arc<str>>,
    closed: bool,
    seq: u64,
    fork_seq: Option<u64>,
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
    /// The persisted events and the reset epoch the shown facts were
    /// built at.
    facts_at: Option<(u64, u64)>,
    /// The activity summary and its memo.
    summarizer: Summarizer,
    /// The lowest entry the fold changed since the summary was asked for.
    summary_touch: Option<usize>,
    /// The session's edits, while watched.
    edits: EditLog,
    /// The session's spans, while watched.
    timeline: crate::timeline::TimelineLog,
    timeline_revision: u64,
    #[cfg(feature = "probe")]
    timeline_derivations: u64,
    replay_complete: bool,
    /// When the newest persisted event happened: an open turn counts up
    /// to it.
    last_time: Option<ev_protocol::Time>,
    /// The children shown inside the rows; see `inline`.
    inlines: inline::Inlines,
    /// The inputs this client sent that are not known to have run.
    own: Vec<Own>,
    /// The inputs a discard was sent for and the server's `discard` event
    /// has not answered.
    removing: Vec<Arc<str>>,
    /// Counts the snapshots built.
    generation: u64,
    /// How long each snapshot waits before it is built; only a test sets
    /// it, to stand for a slow derivation.
    #[cfg(feature = "probe")]
    slow: Duration,
    /// Frames of the stream folded, persisted or not: what the latency
    /// marks of `trace` count by.
    #[cfg(feature = "probe")]
    frames: u64,
    /// Scratch for the regions `rows` recorded, and the empty list that
    /// snapshots without any share.
    changed: Vec<Change>,
    no_changes: Arc<[Change]>,
}

impl Folder {
    /// The frames of the stream folded so far, and the key of the
    /// session's latency marks (`trace`).
    #[cfg(feature = "probe")]
    fn trace_frames(&self) -> (u64, u64) {
        (crate::trace::session(&self.id), self.frames)
    }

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
            captions: captions::Captions::default(),
            rows: Tree::new(),
            index: EntryIndex::default(),
            status: Status::Connecting,
            follow_origin: None,
            lineage: None,
            closed: false,
            seq: 0,
            fork_seq: None,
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
            facts_at: None,
            summarizer: Summarizer::default(),
            summary_touch: None,
            edits: EditLog::default(),
            timeline: crate::timeline::TimelineLog::default(),
            timeline_revision: 0,
            #[cfg(feature = "probe")]
            timeline_derivations: 0,
            replay_complete: false,
            last_time: None,
            inlines: inline::Inlines::default(),
            own: Vec::new(),
            removing: Vec::new(),
            generation: 0,
            #[cfg(feature = "probe")]
            slow: Duration::ZERO,
            #[cfg(feature = "probe")]
            frames: 0,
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
                Signal::Connected => {
                    self.follow_origin = None;
                    self.lineage = None;
                    self.replay_complete = false;
                    self.set_status(Status::Replaying, false);
                }
                Signal::Lineage(id) => {
                    self.lineage = Some(id);
                    self.pending.news = true;
                }
                Signal::FollowOrigin(origin) => self.follow_origin = Some(origin),
                Signal::Lost(why) => self.set_status(Status::Lost(why), true),
                Signal::Missing => self.set_status(Status::Missing, true),
                Signal::MissingReason(why) => self.set_status(Status::MissingReason(why), true),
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
        if let Some(lowest) = self.transcript.take_summary_touch() {
            self.summary_touch = Some(match self.summary_touch {
                Some(usize::MAX) => usize::MAX,
                _ if lowest == usize::MAX => usize::MAX,
                old => old.map_or(lowest, |old| old.min(lowest)),
            });
        }
        if self.edits.watching() {
            for touched in &self.touched {
                if touched.is_all() {
                    self.edits.reset();
                } else {
                    self.edits.touched(touched.entry, touched.item);
                }
            }
        }
        if self.timeline.watching() {
            for touched in &self.touched {
                if touched.is_all() {
                    self.timeline.reset();
                } else {
                    self.timeline.touched(touched.entry);
                }
            }
        }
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
        self.captions.reset();
        self.touched.clear();
        self.streamed = Streamed::default();
        self.pending.stream = true;
        self.pending.rows = true;
        self.index.reset();
        self.status = Status::Replaying;
        self.replay_complete = false;
        self.closed = false;
        self.seq = 0;
        self.lineage = None;
        self.fork_seq = None;
        self.events = 0;
        self.title = None;
        self.summarizer.reset();
        self.summary_touch = None;
        self.edits.reset();
        self.timeline.reset();
        self.last_time = None;
        self.reset_epoch += 1;
        self.controller = "".into();
        self.activity = "".into();
        // the previous rows stay until the replay shows something.
        self.stale = true;
        self.pending.urgent = true;
        self.pending.news = true;
    }

    fn event(&mut self, event: Box<Event>) {
        #[cfg(feature = "probe")]
        {
            self.frames += 1;
        }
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
                self.replay_complete = true;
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
            let seq = event.seq;
            self.seq = self.seq.max(seq);
            self.events += 1;
            self.last_time = Some(event.time);
            self.pending.news = true;
            self.pending.rows = true;
            let event = self.transcript.fold_owned(event);
            if event.kind == ev_protocol::TYPE_SHELL_LIFECYCLE {
                self.timeline.process_changed();
            }
            // cut at chat items, not at activity or generated context.
            if event.kind == ev_protocol::TYPE_MESSAGE
                && self
                    .transcript
                    .source(seq)
                    .and_then(|(entry, item)| self.transcript.item(entry, item))
                    .is_some_and(|item| {
                        matches!(item, Item::User { seq: at, .. } | Item::Assistant { seq: at, .. } if *at == seq)
                    })
            {
                self.fork_seq = self.fork_seq.max(Some(seq));
            }
        }
    }

    /// What the session is doing, as far as the snapshot knows: the
    /// server's `waiting for <model>` stays on its status until the
    /// answer's end, but a turn whose text is arriving is not waiting.
    fn shown_activity(&self, prev: Option<&SessionSnap>) -> Arc<str> {
        if self.activity.starts_with("waiting for ") && !self.streamed.text.is_empty() {
            return shared_str("streaming", prev.map(|p| &p.activity));
        }
        Arc::clone(&self.activity)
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

    /// Notes an input this client submitted, so that the snapshot shows
    /// it as sending until the server records it, and as this client's
    /// after. Only the newest [`OWN`] are kept.
    pub fn sent(&mut self, id: &str, text: &str, mode: SubmitMode) {
        // a retry does not resolve an earlier attempt until it is recorded
        if self.own.iter().any(|own| *own.id == *id) {
            return;
        }
        if self.own.len() == OWN {
            self.own.remove(0);
        }
        self.own.push(Own {
            id: id.into(),
            text: text.into(),
            mode,
            uncertain: false,
        });
        self.pending.news = true;
    }

    /// Notes that a submit may or may not have reached the server.
    pub fn unconfirmed(&mut self, id: &str) {
        if let Some(own) = self.own.iter_mut().find(|own| *own.id == *id)
            && !own.uncertain
        {
            own.uncertain = true;
            self.pending.news = true;
        }
    }

    /// Notes that this attempt failed. An earlier uncertain attempt remains.
    pub fn unsent(&mut self, id: &str) {
        let before = self.own.len();
        self.own.retain(|own| *own.id != *id || own.uncertain);
        self.pending.news |= self.own.len() != before;
    }

    /// Notes that a discard of input `id` was sent.
    pub fn removing(&mut self, id: &str) {
        if !self.removing.iter().any(|r| **r == *id) {
            self.removing.push(id.into());
            self.pending.news = true;
        }
    }

    /// Notes that a discard of input `id` failed.
    pub fn kept(&mut self, id: &str) {
        let before = self.removing.len();
        self.removing.retain(|r| **r != *id);
        self.pending.news |= self.removing.len() != before;
    }

    /// Applies what the hub reports of this client's commands.
    pub(crate) fn local(&mut self, local: Local) {
        match local {
            Local::Sent { id, text, mode } => self.sent(&id, &text, mode),
            Local::Unsent(id) => self.unsent(&id),
            Local::Unconfirmed(id) => self.unconfirmed(&id),
            Local::Removing(id) => self.removing(&id),
            Local::Kept(id) => self.kept(&id),
            Local::Captions {
                epoch,
                inbox,
                owner,
                valid,
            } => {
                let Some((room, generation, lines)) = inbox.take() else {
                    return;
                };
                if epoch == self.reset_epoch
                    && !valid.is_cancelled()
                    && owner.as_ref().is_none_or(|owner| {
                        owner.is_current() && self.follow_origin.as_deref() == Some(owner)
                    })
                {
                    self.pending.news |=
                        self.captions
                            .update(&self.transcript, &room, generation, &lines);
                }
            }
            Local::Ask(question) => question(self),
            Local::Opening(text) => {
                self.index.announce(text);
                self.pending.news = true;
                self.pending.rows = true;
            }
            Local::Inline { call, open } => self.inline_child(call, open),
            Local::WatchCalls(on) => self.watch_calls(on),
            Local::WatchEdits(on) => self.watch_edits(on),
            Local::Release => self.release_children(),
            // the follow task reads the child's slot itself.
            Local::ChildChanged(_) => {}
        }
    }

    /// Where a fork from the message one of whose rows is `row` cuts the
    /// session: after an answer, the answer's own message; after a
    /// prompt, the last message of its turn so far, so the fork holds the
    /// prompt and what it got.
    ///
    /// # Errors
    /// When `row` is not a prompt's or an answer's row of this session.
    pub fn fork_point(&self, row: RowId) -> Result<u64, RequestError> {
        if self.stale {
            return Err(RequestError::new("the session is replaying"));
        }
        let not = || RequestError::new("that row is not a recorded message");
        let (entry, item) = self.index.item_of(&self.rows, row).ok_or_else(not)?;
        let Some(Entry::Turn(turn)) = self.transcript.entries.get(entry) else {
            return Err(not());
        };
        match turn.items.get(item) {
            Some(Item::Assistant { seq, .. }) => Ok(*seq),
            Some(Item::User { .. }) => turn
                .items
                .iter()
                .filter_map(|item| match item {
                    Item::User { seq, .. } | Item::Assistant { seq, .. } => Some(*seq),
                    _ => None,
                })
                .max()
                .ok_or_else(not),
            _ => Err(not()),
        }
    }

    /// The row that shows journal line `seq`, when one does.
    ///
    /// # Errors
    /// When the rows are those of a session being replayed after a reset.
    pub fn row_of_line(&self, seq: u64) -> Result<Option<RowId>, RequestError> {
        if self.stale {
            return Err(RequestError::new("the session is replaying"));
        }
        let Some((entry, item)) = self.transcript.source(seq) else {
            return Ok(None);
        };
        Ok(self
            .index
            .rows_of(entry, Some(item))
            .filter(|rows| !rows.is_empty())
            .and_then(|rows| self.rows.get(rows.start))
            .map(|row| row.id))
    }

    /// The command and output of the shell call whose `Tool` row is
    /// `row`, as the product copies them.
    ///
    /// # Errors
    /// When `row` is not a call's row of this session.
    pub fn shell_transcript(
        &self,
        row: RowId,
    ) -> Result<crate::query::ShellTranscript, RequestError> {
        if self.stale {
            return Err(RequestError::new("the session is replaying"));
        }
        let at = self
            .index
            .tool_of(&self.transcript, row)
            .ok_or_else(|| RequestError::new("that row is not a call"))?;
        crate::query::shell_transcript(&self.transcript, at)
    }

    /// Starts or stops keeping the call index (see
    /// [`SessionSummary::calls_of`]). Starting builds it once from the
    /// transcript, with the next snapshot, which comes at once; from then
    /// on it follows each call folded. Stopping drops it. Unwatched, a
    /// call folded costs nothing for the index.
    pub fn watch_calls(&mut self, on: bool) {
        self.summarizer.watch(on);
        self.pending.news = true;
        self.pending.urgent = true;
    }

    /// Starts or stops keeping the session's edits (see
    /// [`SessionSnap::edits`]). Starting walks the transcript once, with
    /// the next snapshot, which comes at once; from then on each fold
    /// walks only what it touched. Stopping drops them.
    pub fn watch_edits(&mut self, on: bool) {
        if self.edits.watching() == on {
            return;
        }
        self.edits.watch(on);
        self.pending.news = true;
        self.pending.urgent = true;
    }

    /// Starts or stops keeping the session's spans (see
    /// [`SessionSnap::timeline`]). Starting walks the transcript once, with
    /// the next snapshot, which comes at once; from then on each fold
    /// walks only the entries it touched. Stopping drops them.
    pub fn watch_timeline(&mut self, on: bool) {
        if self.timeline.watching() == on {
            return;
        }
        self.timeline.watch(on);
        self.pending.news = true;
        self.pending.urgent = true;
    }

    /// The rows of each edit `edits` names, by its entry and item (an
    /// entry of its own when the item is none): the edit's own rows as
    /// the feed has them, the call's line and its detail rows, with no
    /// group head; an empty list for one that has no rows.
    ///
    /// # Errors
    /// When the rows are those of a session being replayed after a reset.
    pub fn edit_rows(&self, edits: &[(u32, Option<u32>)]) -> Result<Vec<Vec<Row>>, RequestError> {
        if self.stale {
            return Err(RequestError::new("the session is replaying"));
        }
        Ok(edits
            .iter()
            .map(|&(entry, item)| {
                self.index
                    .rows_of(entry as usize, item.map(|i| i as usize))
                    .map(|range| {
                        self.rows
                            .range(range)
                            .filter(|row| !matches!(*row.body, crate::row::RowBody::Group(_)))
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default()
            })
            .collect())
    }

    /// How many calls the summary recorded, counting a rebuild: it does
    /// not move while the index is not watched. For tests.
    #[doc(hidden)]
    pub fn calls_recorded(&self) -> u64 {
        self.summarizer.recorded()
    }

    /// The rows of the calls `calls` name (see
    /// [`Call::at`](crate::summary::Call::at)), each found by its entry
    /// and item in O(1): the row, or none when the call is shown by
    /// another row (a poll of a shell process, a question) or the
    /// session's rows changed since the summary that named it.
    ///
    /// # Errors
    /// When the rows are those of a session being replayed after a reset.
    pub fn call_rows(&self, calls: &[CallAt]) -> Result<Vec<Option<Row>>, RequestError> {
        if self.stale {
            return Err(RequestError::new("the session is replaying"));
        }
        Ok(calls
            .iter()
            .map(|call| self.index.call_row(&self.rows, call))
            .collect())
    }

    /// The inputs that have not run yet, shared with `prev` while equal.
    fn pending_inputs(&mut self, prev: Option<&Arc<[PendingInput]>>) -> Arc<[PendingInput]> {
        let state = &self.transcript.state;
        // an input the server recorded and no longer queues has run, or
        // was discarded: it is not this client's concern any more.
        self.own
            .retain(|own| !state.seen(&own.id) || state.queue().iter().any(|i| *i.id == *own.id));
        self.removing
            .retain(|id| state.queue().iter().any(|i| *i.id == **id));
        if state.queue().is_empty() && self.own.is_empty() {
            return prev
                .filter(|p| p.is_empty())
                .map_or_else(|| Arc::from([]), Arc::clone);
        }
        let opening = crate::row::setup::opening(&self.transcript).map(|input| &input.id);
        let mut list: Vec<PendingInput> = state
            .queue()
            .iter()
            .map(|input| PendingInput {
                id: input.id.as_str().into(),
                text: label(input).into(),
                mode: mode_of(&input.mode),
                from_voice: input.voice.is_some(),
                mine: self.own.iter().any(|own| *own.id == *input.id),
                recorded: true,
                removing: self.removing.iter().any(|id| **id == *input.id),
                uncertain: false,
                opening: opening == Some(&input.id),
            })
            .collect();
        // the feed shows the first one this client sent before the journal
        // has it, when it was announced as the session's opening message
        let mut announced = list.is_empty() && self.index.opening.is_some();
        for own in &self.own {
            if !state.seen(&own.id) {
                list.push(PendingInput {
                    id: Arc::clone(&own.id),
                    text: Arc::clone(&own.text),
                    mode: own.mode,
                    from_voice: false,
                    mine: true,
                    recorded: false,
                    removing: false,
                    uncertain: own.uncertain,
                    opening: std::mem::take(&mut announced),
                });
            }
        }
        match prev {
            Some(prev) if **prev == *list => Arc::clone(prev),
            _ => list.into(),
        }
    }

    /// The slow facts, shared with the last snapshot while no persisted
    /// event arrived since it.
    fn facts(&mut self) -> Arc<SessionFacts> {
        let at = Some((self.events, self.reset_epoch));
        let prev = self.shown.as_ref().map(|p| Arc::clone(&p.facts));
        match prev {
            Some(prev) if self.facts_at == at => prev,
            prev => {
                self.facts_at = at;
                Arc::new(SessionFacts::of(&self.transcript, prev.as_deref()))
            }
        }
    }

    /// The summary: computed when it is due, else the last one.
    fn summary(&mut self, running: bool) -> Arc<SessionSummary> {
        let now = self
            .last_time
            .unwrap_or_else(|| chrono::DateTime::UNIX_EPOCH.fixed_offset());
        let touched = self.summary_touch.take();
        self.summarizer
            .current(&self.transcript, self.events, running, now, touched)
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
            &self.machine,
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
    #[cfg(feature = "probe")]
    #[doc(hidden)]
    pub fn slow_snapshots(&mut self, by: Duration) {
        self.slow = by;
    }

    /// Derives the rows of what changed and returns a snapshot. `lag` is
    /// how long the oldest event in it waited, as the caller measured it:
    /// a publisher builds with zero and sets `lag` and `derive` after.
    #[allow(clippy::too_many_lines)] // one literal of the snapshot's fields
    pub fn snapshot(&mut self, lag: Duration) -> SessionSnap {
        #[cfg(feature = "probe")]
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
            snap.fork_seq = self.fork_seq;
            snap.approval_row = None;
            snap.question_row = None;
            snap.lag = lag;
            snap.reset_epoch = self.reset_epoch;
            // the previous journal stays visible while replay catches up.
            snap.prev_generation = self.generation;
            self.generation += 1;
            snap.generation = self.generation;
            snap.changes = Arc::clone(&self.no_changes);
            snap.full = false;
            if let Some(change) = self.captions.remove_previous(&mut snap.rows) {
                snap.changes = Arc::from([change]);
                self.shown = Some(snap.clone());
            }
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
            let state = &self.transcript.state;
            // the assistant is not about its first message.
            self.title = if state.session.assistant.is_some() {
                Some(state.title.as_str().into())
            } else {
                first_prompt(&self.transcript)
            };
        }
        let running = matches!(
            self.transcript.entries.last(),
            Some(Entry::Turn(turn)) if turn.end.is_none()
        );
        let prev_generation = self.generation;
        self.generation += 1;
        let rows_good = self.rows.take_changes(&mut self.changed);
        // the rows published: the parent's, with the open children's in
        // them, and the regions that turn the last into these.
        let (mut rows, good) = self.combined(rows_good);
        let good = if self.captions.project(&self.transcript, &mut rows) {
            self.changed.clear();
            if let Some(previous) = &self.shown {
                rows.diff(&previous.rows, Row::same, |c| self.changed.push(c));
            }
            self.shown.is_some()
        } else {
            good
        };
        let full = !good;
        let changes = if self.changed.is_empty() {
            Arc::clone(&self.no_changes)
        } else {
            Arc::from(&self.changed[..])
        };
        let shown_pending = self.shown.as_ref().map(|p| Arc::clone(&p.pending));
        let pending = self.pending_inputs(shown_pending.as_ref());
        let facts = self.facts();
        let summary = self.summary(running);
        let edits = self
            .edits
            .current(&self.transcript, &self.index, &self.rows);
        let now = self
            .last_time
            .unwrap_or_else(|| chrono::DateTime::UNIX_EPOCH.fixed_offset());
        #[cfg(feature = "probe")]
        if self.timeline.watching() {
            self.timeline_derivations += 1;
        }
        let timeline = self.timeline.current(&self.transcript, now);
        let prev = self.shown.as_ref();
        let state = &self.transcript.state;
        let settings = &state.session.settings;
        let usage = state.usage;
        let (approval_row, question_row) = if self.closed {
            (None, None)
        } else {
            self.index.wait_rows(state)
        };
        let snap = SessionSnap {
            id: Arc::clone(&self.id),
            rows,
            status: self.status.clone(),
            follow_origin: self.follow_origin.clone(),
            incarnation: state.session.incarnation.as_deref().map(|incarnation| {
                shared_str(incarnation, prev.and_then(|p| p.incarnation.as_ref()))
            }),
            lineage: self.lineage.clone(),
            closed: self.closed,
            seq: self.seq,
            fork_seq: self.fork_seq,
            running,
            open_turn: state
                .turn
                .as_deref()
                .map(|turn| shared_str(turn, prev.and_then(|p| p.open_turn.as_ref()))),
            human_shell_running: running
                && self
                    .transcript
                    .turns()
                    .next_back()
                    .is_some_and(|turn| turn.end.is_none() && turn.is_human_shell()),
            title: self.title.clone().unwrap_or_else(|| self.opening_title()),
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
            approval_row,
            question_row,
            questions_waiting: if self.closed {
                0
            } else {
                state
                    .outstanding_questions()
                    .filter(|card| {
                        matches!(
                            card.status,
                            ev_protocol::async_question::Status::Open
                                | ev_protocol::async_question::Status::DeliveryInterrupted
                        )
                    })
                    .count()
            },
            plan: shared(state.plan.as_ref(), prev.and_then(|p| p.plan.as_ref())),
            totals: Totals {
                turns: u32::try_from(self.transcript.turn_count()).unwrap_or(u32::MAX),
                input_tokens: usage.input_tokens,
                output_tokens: usage.output_tokens,
                cost_usd: (usage.cost_usd > 0.0).then_some(usage.cost_usd),
            },
            facts,
            summary,
            edits,
            timeline_provenance: timeline
                .watched
                .then_some(crate::timeline::TimelineProvenance {
                    fold_epoch: self.reset_epoch,
                    control_revision: self.timeline_revision,
                    replay_complete: self.replay_complete,
                }),
            timeline,
            controller: Controller {
                client: Arc::clone(&self.controller),
                ours: !self.client.is_empty() && *self.controller == *self.client,
            },
            pending,
            gap: self.streamed.gap,
            activity: self.shown_activity(prev),
            model: shared_str(&settings.model, prev.map(|p| &p.model)),
            effort: shared_str(&settings.effort, prev.map(|p| &p.effort)),
            parent: self.parent(prev.and_then(|p| p.parent.as_ref())),
            latest_user_row: self.index.latest_user_row(&self.transcript, &self.rows),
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

/// What an input says, for a pending row: its first [`LINES`] lines, at
/// most [`LABEL_BYTES`] bytes.
fn label(input: &ev_protocol::Input) -> String {
    let text = if input.compact {
        ev_protocol::COMPACT_LABEL
    } else if let Some(voice) = input.voice.as_ref().filter(|v| !v.human.is_empty()) {
        &voice.human
    } else if input.text.is_empty() {
        let n = input.attachments.len();
        return format!("{n} image{}", if n == 1 { "" } else { "s" });
    } else {
        &input.text
    };
    let mut out = String::new();
    let mut cut = false;
    for (at, line) in text.lines().enumerate() {
        if at == LINES || out.len() + line.len() > LABEL_BYTES {
            cut = true;
            if at < LINES && out.is_empty() {
                // one long line: keep its start.
                let end = (0..=LABEL_BYTES.min(line.len()))
                    .rev()
                    .find(|&i| line.is_char_boundary(i))
                    .unwrap_or(0);
                out.push_str(&line[..end]);
            }
            break;
        }
        if at > 0 {
            out.push('\n');
        }
        out.push_str(line);
    }
    if cut {
        out.push_str("...");
    }
    if ev_protocol::delegated_input_source(&input.from).is_some() {
        out.insert_str(0, crate::row::FROM_ASSISTANT);
    } else if input.from == ev_protocol::INPUT_FROM_SCHEDULE {
        out.insert_str(0, crate::row::SCHEDULED_RUN);
    }
    out
}

/// The mode of a recorded input.
fn mode_of(mode: &str) -> SubmitMode {
    if mode == ev_protocol::STEER {
        SubmitMode::Steer
    } else {
        SubmitMode::Queue
    }
}

impl Folder {
    /// The title of a session whose first message waits for its sources.
    fn opening_title(&self) -> Arc<str> {
        let queued = crate::row::setup::opening(&self.transcript).map(|input| &*input.text);
        let text = queued.or(self.index.opening.as_deref());
        text.map_or_else(|| "".into(), |text| ev_protocol::title(text).into())
    }
}

/// The title of a session: its first prompt, as the server titles it.
/// Asked on every snapshot until there is one, so only turns are walked,
/// not the notes between them.
fn first_prompt(transcript: &Transcript) -> Option<Arc<str>> {
    transcript.indexed_turns().find_map(|turn| {
        turn.items.iter().find_map(|item| match item {
            Item::User { text, .. } => Some(ev_protocol::title(text).into()),
            _ => None,
        })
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
    /// What the follow does for the children it inlines.
    children: ChildHandle,
    links: FxHashMap<SessionKey, Link>,
    /// Where a watcher of a child tells this task it published.
    watching: UnboundedSender<Local>,
    cancel: CancellationToken,
    timeline_pending: Vec<TimelinePending>,
}

/// The follow of one child session this task holds.
struct Link {
    slot: Slot<SessionSnap>,
    /// How many inlined calls name the child.
    refs: u32,
    /// Ends the watcher.
    stop: CancellationToken,
    /// A change was reported and not read yet.
    unread: Arc<AtomicBool>,
}

async fn watch_child(
    slot: Slot<SessionSnap>,
    stop: CancellationToken,
    unread: Arc<AtomicBool>,
    key: SessionKey,
    tell: UnboundedSender<Local>,
    mut seen: u64,
) {
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            () = slot.changed(seen) => {}
        }
        seen = slot.generation();
        // one report is owed while the last is unread.
        if !unread.swap(true, Ordering::AcqRel)
            && tell.send(Local::ChildChanged(key.clone())).is_err()
        {
            return;
        }
    }
}

#[cfg(test)]
#[tokio::test]
async fn child_publish_before_the_watcher_first_polls_is_reported() {
    let key = SessionKey::new("alpha", "child");
    let slot = Slot::new(
        Arc::new(SessionSnap::connecting("child".into())),
        &crate::slot::Wakes::new(|| {}),
    );
    let (tell, mut reports) = tokio::sync::mpsc::unbounded_channel();
    let (opening, seen) = slot.load_with_generation();
    let watcher = watch_child(
        slot.clone(),
        CancellationToken::new(),
        Arc::new(AtomicBool::new(false)),
        key.clone(),
        tell,
        seen,
    );
    let mut next = SessionSnap::connecting("child".into());
    next.seq = 1;
    slot.publish(Arc::new(next));
    assert_eq!(opening.seq, 0);
    tokio::select! {
        biased;
        () = watcher => panic!("watcher ended"),
        () = std::future::ready(()) => {}
    }
    assert!(matches!(reports.try_recv(), Ok(Local::ChildChanged(changed)) if changed == key));
}

impl Publisher {
    fn prune_timeline(&mut self) {
        self.timeline_pending
            .retain(|pending| !pending.reply.is_closed());
    }

    fn timeline_control(&mut self, control: TimelineControl) {
        self.prune_timeline();
        match control {
            TimelineControl::Acquire {
                lease,
                revision,
                reply,
            } => {
                self.folder.timeline_revision = revision;
                self.folder.watch_timeline(true);
                if !reply.is_closed() {
                    self.timeline_pending.push(TimelinePending {
                        lease,
                        revision,
                        reply,
                    });
                }
                // an already-active idle owner still owes this acquisition
                // a publication derived under the consumed control.
                self.publish();
            }
            TimelineControl::Release {
                lease,
                revision,
                keep,
                reply,
            } => {
                self.timeline_pending
                    .retain(|pending| pending.lease != lease);
                self.folder.timeline_revision = revision;
                self.folder.watch_timeline(keep);
                let _ = reply.send(());
                self.publish();
            }
            #[cfg(feature = "probe")]
            TimelineControl::Inspect(reply) => {
                let _ = reply.send(crate::timeline::OwnerState {
                    watching: self.folder.timeline.watching(),
                    derivations: self.folder.timeline_derivations,
                    pending: self.timeline_pending.len(),
                    revision: self.folder.timeline_revision,
                    seq: self.folder.seq,
                });
            }
        }
        self.prune_timeline();
    }

    #[cfg(feature = "probe")]
    async fn held_replay(
        &mut self,
        gate: &crate::timeline::ReplayGate,
        controls: &mut UnboundedReceiver<TimelineControl>,
    ) -> bool {
        gate.enter();
        loop {
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => return false,
                Some(control) = controls.recv() => self.timeline_control(control),
                permit = gate.proceed.acquire() => { drop(permit); return true; }
            }
        }
    }

    #[cfg(feature = "probe")]
    fn received_trace(&self, signals: &[Signal], received: Instant) {
        if crate::trace::on() {
            let frames = signals
                .iter()
                .filter(|s| matches!(s, Signal::Event(_)))
                .count() as u64;
            let (key, so_far) = self.folder.trace_frames();
            if frames > 0 {
                crate::trace::mark(
                    crate::trace::Hop::Received,
                    key,
                    so_far + 1,
                    so_far + frames,
                    received.into_std(),
                );
            }
        }
    }

    /// Applies what the hub or a watcher reports, and does what the
    /// folder then asks for the children.
    fn local(&mut self, local: Local) {
        let was_pending = self.folder.has_pending();
        if let Local::ChildChanged(key) = &local {
            if let Some(link) = self.links.get(key) {
                link.unread.store(false, Ordering::Release);
                let snap = link.slot.load();
                self.folder.child_snapshot(key, &snap);
            }
        } else {
            self.folder.local(local);
        }
        self.serve_children();
        self.settled(was_pending, Instant::now());
    }

    async fn locals_between_chunks(
        &mut self,
        locals: &mut UnboundedReceiver<Local>,
        controls: &UnboundedReceiver<TimelineControl>,
    ) {
        for _ in 0..LOCALS_PER_CHUNK {
            // let the next source step or select handle a ready control.
            if locals.is_empty() || !controls.is_empty() {
                break;
            }
            // a sender mid-send can make try_recv park the runtime thread.
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => break,
                Some(local) = locals.recv() => self.local(local),
                () = std::future::ready(()) => break,
            }
        }
    }

    /// Starts and ends the follows of children, as the folder asks.
    fn serve_children(&mut self) {
        loop {
            let actions = self.folder.take_actions();
            if actions.is_empty() {
                return;
            }
            for action in actions {
                match action {
                    ChildAction::Follow(key) => self.follow_child(key),
                    ChildAction::Release(key) => self.release_child(&key),
                    ChildAction::Forward {
                        session,
                        call,
                        open,
                    } => self.children.inline(&session, call, open),
                }
            }
        }
    }

    fn follow_child(&mut self, key: SessionKey) {
        if let Some(link) = self.links.get_mut(&key) {
            link.refs += 1;
            return;
        }
        let Some(slot) = self.children.open(&key) else {
            return;
        };
        let stop = self.cancel.child_token();
        let unread = Arc::new(AtomicBool::new(false));
        // replay can publish before the watcher first runs; start from the
        // same generation as the snapshot folded below.
        let (initial, seen) = slot.load_with_generation();
        self.children.spawn(watch_child(
            slot.clone(),
            stop.clone(),
            Arc::clone(&unread),
            key.clone(),
            self.watching.clone(),
            seen,
        ));
        self.folder.child_snapshot(&key, &initial);
        self.links.insert(
            key,
            Link {
                slot,
                refs: 1,
                stop,
                unread,
            },
        );
    }

    fn release_child(&mut self, key: &SessionKey) {
        let Some(link) = self.links.get_mut(key) else {
            return;
        };
        link.refs = link.refs.saturating_sub(1);
        if link.refs == 0
            && let Some(link) = self.links.remove(key)
        {
            link.stop.cancel();
            self.children.close(key);
        }
    }

    /// The follow ended: the children it held are released.
    fn end(&mut self) {
        self.timeline_pending.clear();
        for (key, link) in self.links.drain() {
            link.stop.cancel();
            self.children.close(&key);
        }
    }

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
        self.prune_timeline();
        let started = Instant::now();
        let mut snap = self.folder.snapshot(Duration::ZERO);
        let built = Instant::now();
        snap.derive = built - started;
        snap.lag = self.oldest.take().map_or(Duration::ZERO, |at| built - at);
        #[cfg(feature = "probe")]
        if crate::trace::on() {
            let (session, folded) = self.folder.trace_frames();
            crate::trace::mark(
                crate::trace::Hop::Published,
                session,
                snap.generation,
                folded,
                built.into_std(),
            );
        }
        let provenance = snap.timeline_provenance.filter(|provenance| {
            snap.timeline.watched && provenance.fold_epoch == snap.reset_epoch
        });
        self.slot.publish(Arc::new(snap));
        let mut at = 0;
        while at < self.timeline_pending.len() {
            if self.timeline_pending[at].reply.is_closed() {
                self.timeline_pending.swap_remove(at);
            } else if let Some(provenance) =
                provenance.filter(|p| p.control_revision >= self.timeline_pending[at].revision)
            {
                let pending = self.timeline_pending.swap_remove(at);
                let _ = pending.reply.send(Activation {
                    provenance,
                    generation: self.slot.generation(),
                });
            } else {
                at += 1;
            }
        }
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
    let channel = tokio::sync::mpsc::unbounded_channel();
    let children = ChildHandle::none();
    let env = FollowEnv {
        interval,
        #[cfg(feature = "probe")]
        yields: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        children,
        timeline_controls: tokio::sync::mpsc::unbounded_channel().1,
        #[cfg(feature = "probe")]
        replay_gate: None,
    };
    follow_counting(folder, batches, channel, slot, cancel, env).await;
}

/// What a follow task takes from the hub.
pub(crate) struct FollowEnv {
    pub(crate) timeline_controls: UnboundedReceiver<TimelineControl>,
    #[cfg(feature = "probe")]
    pub(crate) replay_gate: Option<Arc<crate::timeline::control::ReplayGate>>,
    /// The least time between publishes.
    pub(crate) interval: Duration,
    /// Where to count the yields of a long batch: diagnostic bookkeeping
    /// that only a probe build pays for.
    #[cfg(feature = "probe")]
    pub(crate) yields: Arc<std::sync::atomic::AtomicU64>,
    /// What the follow takes from the hub for its children.
    pub(crate) children: ChildHandle,
}

/// [`follow`], adding to `env.yields` each time the task gave the worker
/// up between the chunks of a long batch. A test reads it to check that a
/// long replay yields; it changes nothing else.
pub(crate) async fn follow_counting(
    folder: Folder,
    mut batches: Receiver<Batch>,
    (tell, mut locals): (UnboundedSender<Local>, UnboundedReceiver<Local>),
    slot: Slot<SessionSnap>,
    cancel: CancellationToken,
    env: FollowEnv,
) {
    let FollowEnv {
        mut timeline_controls,
        #[cfg(feature = "probe")]
        mut replay_gate,
        interval,
        #[cfg(feature = "probe")]
        yields,
        children,
    } = env;
    let mut state = Publisher {
        folder,
        slot,
        pace: Pace::new(),
        interval,
        oldest: None,
        children,
        links: FxHashMap::default(),
        watching: tell,
        cancel: cancel.clone(),
        timeline_pending: Vec::new(),
    };
    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => {
                state.end();
                return;
            }
            Some(control) = timeline_controls.recv() => state.timeline_control(control),
            batch = batches.recv() => {
                let Some(Batch { signals, received }) = batch else {
                    // the source ended: show what is held.
                    if state.folder.has_pending() {
                        state.publish();
                    }
                    state.end();
                    return;
                };
                #[cfg(feature = "probe")]
                state.received_trace(&signals, received);
                let mut rest = signals.into_iter();
                loop {
                    if cancel.is_cancelled() { state.end(); return; }
                    if let Ok(control) = timeline_controls.try_recv() {
                        state.timeline_control(control);
                    }
                    let was_pending = state.folder.has_pending();
                    state.folder.apply(rest.by_ref().take(CHUNK));
                    #[cfg(feature = "probe")]
                    if crate::trace::on() {
                        let (key, so_far) = state.folder.trace_frames();
                        crate::trace::mark(
                            crate::trace::Hop::Applied,
                            key,
                            so_far,
                            0,
                            std::time::Instant::now(),
                        );
                    }
                    if state.folder.replaying() {
                        state.folder.catch_up();
                    }
                    state.settled(was_pending, received);
                    #[cfg(feature = "probe")]
                    if let Some(gate) = replay_gate.take()
                        && !state.held_replay(&gate, &mut timeline_controls).await
                    {
                        state.end(); return;
                    }
                    state.locals_between_chunks(&mut locals, &timeline_controls).await;
                    if rest.len() == 0 {
                        break;
                    }
                    // other follows run between chunks.
                    #[cfg(feature = "probe")]
                    yields.fetch_add(1, Ordering::Relaxed);
                    tokio::task::yield_now().await;
                }
            }
            Some(local) = locals.recv() => state.local(local),
            () = state.pace.fired() => {
                if state.folder.has_pending() {
                    state.publish();
                }
            }
        }
    }
}
