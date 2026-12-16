//! Commands from the UI, and how their outcomes come back.
//!
//! Contract: `Hub::request` never blocks. It numbers the command
//! ([`RequestId`]) and queues it to the runtime, where one worker per
//! session sends that session's commands to the source in the order they
//! were made; sessions do not wait for each other. A command changes no
//! transcript: the session's rows change only when the server's event
//! arrives through the follow. What a command did is published in a
//! [`Requests`] snapshot: how many commands of each session are waiting,
//! and the outcome of each command by its [`RequestId`] until the UI
//! acknowledges it with `Hub::acknowledge`. The UI decides what became of
//! a command from its own outcome and from nothing else: a session going
//! idle, or the last error of the session, can belong to another command.
//!
//! A command that another client's control refuses fails as
//! [`RequestError::NotController`], naming that client, and is neither
//! sent again nor preceded by a claim: the viewer asks its user first,
//! then sends [`Command::Claim`] and the command again. Who controls a
//! session, and whether this client does, is in its snapshot.
//!
//! A command for a session that is not open fails at once, without
//! reaching the source. A queue holds [`QUEUE`] commands; one more fails
//! with a message instead of waiting. A failed command does not stop the
//! ones behind it.

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ev_protocol::Reply;
use ev_protocol::command::{ExpectTitle, TitleEdit};
use rustc_hash::FxHashMap;
use tokio::sync::mpsc::Receiver;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio_util::sync::CancellationToken;

use crate::directory::SessionKey;
use crate::session::{Local, SessionSnap};
use crate::slot::Slot;
use crate::source::Source;

/// Commands one session queues before the next is refused.
pub(crate) const QUEUE: usize = 64;
/// Outcomes one session keeps for the UI to read. Past it the oldest
/// finished one is dropped, counted in [`SessionRequests::dropped`]; a
/// command that still waits is never dropped, so with every kept
/// outcome pending the list can exceed this. That is bounded by what the
/// queue and the source hold in flight, not by the UI.
pub const OUTCOMES: usize = 64;
/// Sessions whose last error is kept once nothing of theirs waits.
const KEPT_ERRORS: usize = 256;

/// The observed owner and incarnation frozen with one input ID.
#[derive(Clone, Debug)]
pub struct SubmitBinding(pub(crate) Arc<SubmitContext>);

impl Eq for SubmitBinding {}

impl PartialEq for SubmitBinding {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Debug)]
pub(crate) struct SubmitContext {
    pub(crate) session: SessionKey,
    pub(crate) incarnation: Option<Arc<str>>,
    pub(crate) live: bool,
    pub(crate) origin: Option<Arc<crate::DirectoryRoute>>,
    pub(crate) start_route: Option<crate::DirectoryRoute>,
    pub(crate) may_be_accepted: AtomicBool,
}

impl SubmitBinding {
    /// Compare the observed source with a rendered snapshot. The transport
    /// separately requires a live route and a nonempty incarnation for writes.
    pub fn observed(&self, snapshot: &crate::SessionSnap) -> bool {
        self.0.incarnation == snapshot.incarnation
            && self.0.origin == snapshot.follow_origin
            && self.0.session.id == snapshot.id
    }

    /// Whether both bindings identify the same still-current session owner.
    pub fn same_owner(&self, other: &Self) -> bool {
        let a = &self.0;
        let b = &other.0;
        a.session == b.session
            && a.incarnation
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            && a.incarnation == b.incarnation
            && a.origin
                .as_deref()
                .zip(b.origin.as_deref())
                .is_some_and(|(a, b)| a.is_current() && b.is_current() && a == b)
            && a.start_route == b.start_route
            && a.start_route
                .as_ref()
                .is_none_or(crate::DirectoryRoute::is_current)
    }

    /// The selected incarnation, only while its observed owner is current.
    pub fn incarnation(&self) -> Option<&str> {
        self.same_owner(self)
            .then_some(self.0.incarnation.as_deref())
            .flatten()
    }

    /// Whether this live feed still belongs to the session returned by create.
    pub fn matches_live_incarnation(&self, incarnation: &str) -> bool {
        self.0.live && self.incarnation() == Some(incarnation)
    }

    pub(crate) fn failed(&self, error: RequestError) -> RequestError {
        if error.is_uncertain() {
            self.0.may_be_accepted.store(true, Ordering::Release);
            error
        } else if self.0.may_be_accepted.load(Ordering::Acquire) {
            RequestError::Uncertain(
                format!("{error}; an earlier attempt may have been accepted").into(),
            )
        } else {
            error
        }
    }
}

/// What the UI asks of a session.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Sends input; the server accepts an input `id` once. The
    /// `attachments` are images the server already holds
    /// ([`Hub::upload`](crate::Hub::upload) made them): empty for text
    /// alone. An input of images only shows their count as its text.
    Submit {
        text: String,
        id: String,
        mode: SubmitMode,
        attachments: Vec<ev_protocol::Attachment>,
        take_control: bool,
    },
    /// Queues a staged draft only in the journal and mode it was sent for.
    PlanQueue {
        id: String,
        text: String,
        lineage: String,
        expected_planning: bool,
        attachments: Vec<ev_protocol::Attachment>,
        take_control: bool,
    },
    /// Steers only the named turn; never starts another turn.
    Steer {
        id: String,
        text: String,
        turn: String,
        attachments: Vec<ev_protocol::Attachment>,
        take_control: bool,
    },
    /// Runs a command in the selected session, without a model turn.
    Shell { id: String, command: String },
    /// Decides the approval that waits.
    Decide {
        approval: String,
        approved: bool,
        reason: String,
    },
    /// Answers the question that waits.
    Answer {
        question: String,
        answers: Vec<Reply>,
    },
    /// Sends an operation on a nonblocking question card exactly as
    /// given: its target as the owner named it
    /// ([`Hub::question`](crate::Hub::question) reads it) and an
    /// operation id the caller kept before sending. After an uncertain
    /// outcome send the same request again; the owner answers a repeated
    /// operation with its first receipt and never takes a second reply.
    QuestionOperation(Box<ev_protocol::async_question::Request>),
    /// Cancels the named turn (`turn` empty: whichever runs for legacy callers).
    /// A bound interrupt can atomically take control when explicitly allowed.
    Interrupt { turn: String, take_control: bool },
    /// Removes an input the server recorded and no turn has read yet (a
    /// [`PendingInput`](crate::PendingInput) that is `recorded`). It
    /// never takes control: another client's control fails it as
    /// [`RequestError::NotController`]. An input that is not recorded is
    /// refused at once, without reaching the source, and so is one
    /// already being removed. The row leaves the snapshot when the
    /// server's `discard` event arrives, never before.
    Discard { input: String },
    /// Switches the session's provider, model or effort from the next
    /// turn on; an empty field keeps its value. The pickers' choices
    /// come from [`Hub::models`](crate::Hub::models). Like every command
    /// but `Claim` it never takes control: another client's control fails
    /// it as [`RequestError::NotController`]. The change shows in the
    /// snapshot's `model` and `effort` when the server's event arrives,
    /// not before.
    Configure {
        provider: String,
        model: String,
        effort: String,
    },
    /// Sets the session's title, its description, or both, as the
    /// details panel's editor does: `None` keeps a field and `Some("")`
    /// clears it, so that the label routine's shows again. With
    /// `expect_title` the change fails if a newer title than that one
    /// replaced it meanwhile. The change shows in the snapshot's facts
    /// when the server's event arrives, not before.
    SetMeta {
        title: Option<String>,
        description: Option<String>,
        expect_title: Option<ExpectTitle>,
    },
    /// Changes the session's goal; see [`GoalCommand`]. The goal shows in
    /// the snapshot's facts when the server's event arrives.
    Goal(GoalCommand),
    /// Turns Plan mode on or off without sending input or creating the
    /// draft (the server's `planning.set`). The server refuses it unless
    /// the session is idle and open, and while a goal works. The mode
    /// shows in the snapshot's `facts.planning` when the event arrives.
    Planning { enabled: bool },
    /// Accepts the presented plan for implementation as a goal: one
    /// steer input with the fixed text and the exact `version` and
    /// `content` of the plan the reader reviewed (`plan`). The server answers
    /// `saved plan changed; reload, review and present it again` when the
    /// file moved on. Like a submit it carries an input `id`, so a repeat
    /// starts no second run, and it shows as a pending input until the
    /// server's event arrives or the request fails.
    ImplementPlan {
        id: String,
        /// The draft as the reader reviewed it: its version and text,
        /// shared with the read that produced it, not copied.
        plan: Arc<ev_protocol::FileContent>,
    },
    /// Takes control of the session. For a confirmed stop, use
    /// [`Command::Interrupt`] with `take_control` so the turn is checked first.
    Claim,
}

impl Command {
    pub(crate) fn input_takes_control(&self) -> bool {
        matches!(
            self,
            Self::Submit {
                take_control: true,
                ..
            } | Self::PlanQueue {
                take_control: true,
                ..
            } | Self::Steer {
                take_control: true,
                ..
            }
        )
    }

    pub(crate) fn is_input(&self) -> bool {
        matches!(
            self,
            Self::Submit { .. }
                | Self::Steer { .. }
                | Self::PlanQueue { .. }
                | Self::ImplementPlan { .. }
                | Self::Shell { .. }
        )
    }

    pub(crate) fn guarded_title(&self) -> bool {
        matches!(
            self,
            Self::SetMeta {
                title: Some(_),
                expect_title: Some(_),
                ..
            }
        )
    }

    /// Whether a failure that can only arise after the request left
    /// (a cut connection, a body that could not be read, a proxy's
    /// answer) leaves the outcome open: the server may have acted.
    pub(crate) fn may_act_unseen(&self) -> bool {
        self.guarded_title()
            || matches!(
                self,
                Self::Submit { .. }
                    | Self::Steer { .. }
                    | Self::Planning { .. }
                    | Self::PlanQueue { .. }
                    | Self::ImplementPlan { .. }
                    | Self::Shell { .. }
                    | Self::Goal(_)
                    | Self::Interrupt { .. }
                    | Self::QuestionOperation(_)
            )
    }

    /// Whether a server `unavailable` may leave a journal write pending
    /// for recovery.
    pub(crate) fn unavailable_is_open(&self) -> bool {
        self.guarded_title()
            || matches!(
                self,
                Self::Submit { .. }
                    | Self::Steer { .. }
                    | Self::Planning { .. }
                    | Self::PlanQueue { .. }
                    | Self::ImplementPlan { .. }
                    | Self::Shell { .. }
                    | Self::QuestionOperation(_)
            )
    }
}

/// A question or a change for a machine's memory store: the facts that
/// sessions, projects and the machine keep, and the proposals of its
/// consolidation. It is not about one session, so it goes to a machine,
/// through the typed methods of [`Hub`](crate::Hub) (`session_memory`,
/// `add_fact` and the others).
#[derive(Clone, Debug, PartialEq)]
pub enum MemoryRequest {
    /// The facts a session sees, forgotten ones too.
    Session(String),
    /// The facts of the machine (`level` `machine`) or of a project.
    Scope {
        level: String,
        scope: String,
    },
    Add(ev_client::FactDraft),
    Change {
        id: String,
        change: ev_client::FactChange,
    },
    /// Every version of a fact; `session` adds those in that session's log.
    History {
        id: String,
        session: String,
    },
    Proposals,
    Decide {
        id: String,
        accept: bool,
    },
}

/// What the store answered.
#[derive(Clone, Debug, PartialEq)]
pub enum MemoryAnswer {
    List(Arc<ev_client::MemoryList>),
    Fact(Arc<ev_protocol::Fact>),
    Versions(Arc<[ev_protocol::Version]>),
    Proposals(Arc<[ev_client::Proposal]>),
    /// A decision was recorded.
    Done,
}

/// What a watch of a machine's memory store reports.
#[derive(Clone, Debug, PartialEq)]
pub enum MemoryEvent {
    /// A fact changed (or was added): the version the store wrote, with
    /// the store's sequence number.
    Version(Box<ev_protocol::Version>),
    /// The replay of what was missed ended: what follows is live. Sent
    /// once per connection.
    Ready,
    /// The connection ended or failed, with why; the watch connects again
    /// after a delay, from the last sequence it delivered.
    Lost(Arc<str>),
    /// The replay repeatedly failed to decode at the same cursor. The
    /// watch stopped without skipping the unreadable record.
    Failed(Arc<str>),
}

/// An image to upload to a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    /// What the chip and the message call it: the file's name. The
    /// attachment keeps it, as the server does not.
    pub name: String,
    /// The content type, such as `image/png`.
    pub mime: String,
    pub bytes: Arc<[u8]>,
}

/// An exact, caller-persisted fork intent. The source key routes the request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkRequest {
    pub target: String,
    pub seq: u64,
    /// Skip creation only if this exact fork's creation is already confirmed.
    pub created: bool,
    /// The selected source life, required before creation.
    pub source_incarnation: Option<String>,
    /// The in-memory route observed at creation, when available.
    pub source_binding: Option<SubmitBinding>,
    /// The incarnation returned by the confirmed creation, for retry.
    pub incarnation: Option<String>,
    /// `None` creates an idle fork.
    pub input: Option<ForkInput>,
}

/// The frozen first turn. The caller supplies a stable input id for retries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkInput {
    pub id: String,
    pub text: String,
    pub images: Vec<ForkImage>,
}

impl ForkInput {
    /// Checks the frozen input locally before any fork creation or upload.
    pub fn validate(&self) -> Result<(), RequestError> {
        if !ev_protocol::peer::valid_session(&self.id)
            || self.images.len() > 8
            || self.text.len() > ev_protocol::MAX_INPUT_TEXT
            || (self.text.trim().is_empty() && self.images.is_empty())
        {
            return Err(RequestError::new("invalid first input for the fork"));
        }
        Ok(())
    }
}

/// A source attachment and its exact bytes, staged by the caller before sending.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkImage {
    pub attachment: ev_protocol::Attachment,
    pub bytes: Arc<[u8]>,
}

/// A confirmed fork, even if uploading or sending its first input failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Forked {
    pub target: SessionKey,
    pub incarnation: Option<String>,
    /// `Ok(())` if no first input was requested or the server accepted it.
    pub first_input: Result<(), RequestError>,
}

/// Why an image did not upload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadError {
    /// The server has no route for images (a `404`): it is older than
    /// the feature, and the user updates ev there.
    Unsupported { name: Arc<str> },
    /// The upload failed or the server refused the image.
    Failed { name: Arc<str>, reason: Arc<str> },
}

impl UploadError {
    /// The name of the image that did not upload.
    pub fn name(&self) -> &str {
        match self {
            Self::Unsupported { name } | Self::Failed { name, .. } => name,
        }
    }
}

impl fmt::Display for UploadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported { name } => write!(
                f,
                "Could not upload {name}: this server takes no images; update ev there"
            ),
            Self::Failed { name, reason } => write!(f, "Could not upload {name}: {reason}"),
        }
    }
}

impl std::error::Error for UploadError {}

/// A change of a session's goal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GoalCommand {
    /// Sets the goal. The `id` makes a repeat start no second goal; take
    /// it from [`GoalCommand::set`].
    Set {
        id: String,
        objective: String,
        expect: ev_protocol::command::ExpectGoal,
        take_control: bool,
    },
    /// Changes the objective without changing the token budget.
    Edit {
        objective: String,
        expect: ev_protocol::command::ExpectGoal,
    },
    Pause(ev_protocol::command::ExpectGoal),
    Resume(ev_protocol::command::ExpectGoal),
    Clear(ev_protocol::command::ExpectGoal),
}

impl GoalCommand {
    /// A new goal with a fresh id.
    pub fn set(
        objective: &str,
        expect: ev_protocol::command::ExpectGoal,
        take_control: bool,
    ) -> Self {
        Self::Set {
            id: ev_client::new_input_id(),
            objective: objective.into(),
            expect,
            take_control,
        }
    }
}

/// What a refresh of the label came to: the label the server wrote, and
/// whether the custom title it was asked to replace was cleared.
#[derive(Clone, Debug, PartialEq)]
pub struct Refreshed {
    pub label: Arc<ev_client::Label>,
    /// `Ok` when no title reset was asked for. The label was refreshed
    /// either way: a failed reset says why the custom title stays.
    pub title_reset: Result<(), RequestError>,
}

/// How a submitted input meets a turn that runs: the composer's Enter
/// steers and Cmd-Enter queues. With no turn running both start one.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum SubmitMode {
    /// The model reads it at its next step, and tool calls of that step
    /// that have not started are skipped (the protocol's `steer`).
    Steer,
    /// It waits for the turn to end and runs as a turn of its own (the
    /// protocol's `queue`).
    #[default]
    Queue,
}

impl SubmitMode {
    /// The protocol's name for the mode.
    pub fn name(self) -> &'static str {
        match self {
            Self::Steer => ev_protocol::STEER,
            Self::Queue => ev_protocol::QUEUE,
        }
    }
}

/// Names one command, to match its outcome.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RequestId(pub u64);

/// The server's own refusal text when present, otherwise the client error.
pub(crate) fn client_error_text(error: &ev_client::Error) -> Cow<'_, str> {
    match error {
        ev_client::Error::Refused { text, .. } if !text.is_empty() => Cow::Borrowed(text),
        other => Cow::Owned(other.to_string()),
    }
}

/// Why a command failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestError {
    /// The command was refused or could not be sent, with the server's
    /// words or ours.
    Failed(Arc<str>),
    /// A memory-watch frame could not be decoded.
    MemoryWatchDecode(Arc<str>),
    /// Another client controls the session, so the server refused the
    /// command. Nothing was claimed and the command was not sent again:
    /// taking control from that client is the user's decision, made
    /// with [`Command::Claim`] after the user confirms it. `controller`
    /// is that client's id as the session's snapshot last showed it,
    /// empty when the session had not said.
    NotController { controller: Arc<str> },
    /// The request left and the failure can only arise after the server
    /// may have acted (the connection was lost after the send, the
    /// answer of a 200 could not be read, a proxy answered in the
    /// server's place). The command may have been accepted: not a
    /// refusal, and not to be shown as one. Sending a command that
    /// carries an input id again is safe.
    Uncertain(Arc<str>),
}

impl RequestError {
    /// A failure with `message`.
    pub fn new(message: &str) -> Self {
        Self::Failed(message.into())
    }

    /// Whether the command may have been accepted all the same.
    pub fn is_uncertain(&self) -> bool {
        matches!(self, Self::Uncertain(_))
    }

    /// Whether another client's control refused the command.
    pub fn is_not_controller(&self) -> bool {
        matches!(self, Self::NotController { .. })
    }
}

impl fmt::Display for RequestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Failed(message) | Self::Uncertain(message) | Self::MemoryWatchDecode(message) => {
                f.write_str(message)
            }
            Self::NotController { controller } if controller.is_empty() => {
                f.write_str("another client controls this session")
            }
            Self::NotController { controller } => {
                write!(f, "{controller} controls this session")
            }
        }
    }
}

impl std::error::Error for RequestError {}

/// The last command of a session that failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestFailure {
    pub id: RequestId,
    pub error: RequestError,
}

/// What became of one command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It waits in the session's queue or is being sent.
    Pending,
    /// The server accepted it. That is all `Accepted` says: what the
    /// command did shows in the events of the follow.
    Accepted,
    /// A guarded title save was accepted and wrote this exact version.
    TitleSaved(Arc<TitleEdit>),
    /// The selection was accepted at this journal cursor.
    PlanningSaved(Arc<ev_protocol::command::Accepted>),
    /// It failed, or was refused, with this error.
    Failed(RequestError),
}

/// What a caller may conclude about a command it follows; see
/// [`Requests::fate`]. Match it without a wildcard arm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate<'a> {
    /// No result yet: the command is queued or being sent, or its
    /// outcome is not published yet. Keep the state that follows it and
    /// ask again on the next snapshot.
    Waiting,
    /// The server accepted it. Act on it, then acknowledge the id with
    /// `Hub::acknowledge`, and never ask about that id again.
    Accepted,
    /// It failed or was refused. Show the error, then acknowledge the id
    /// with `Hub::acknowledge`, and never ask about that id again.
    Failed(&'a RequestError),
    /// The outcome was dropped for the bound before it was read. It is
    /// neither success nor failure: the server may have accepted the
    /// command or refused it. Say that the result is unknown and keep
    /// whatever the user could need to retry; stop waiting. There is
    /// nothing to acknowledge. An id the caller already acknowledged
    /// must not be asked about again: it can answer `Unknown` too.
    Unknown,
}

/// What the commands of one session have come to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionRequests {
    pub session: SessionKey,
    /// Commands accepted into the queue and not finished.
    pub pending: u32,
    /// The last one that failed, until another fails. It is not the
    /// outcome of any command in particular: two commands can fail before
    /// the UI reads, and the later one then hides the earlier. Read
    /// [`Requests::outcome`] of the command the UI sent.
    pub last_error: Option<RequestFailure>,
    /// The outcomes the UI has not acknowledged, oldest first, at most
    /// [`OUTCOMES`]. Shared between snapshots while they do not change.
    pub outcomes: Arc<Vec<(RequestId, Outcome)>>,
    /// Outcomes dropped for the bound, oldest first, unread.
    pub dropped: u64,
    /// The highest request id whose outcome was dropped for the bound,
    /// `0` when none was. See [`Requests::evicted`].
    pub floor: u64,
}

impl SessionRequests {
    fn new(session: SessionKey) -> Self {
        Self {
            session,
            pending: 0,
            last_error: None,
            outcomes: Arc::default(),
            dropped: 0,
            floor: 0,
        }
    }

    /// The outcome of command `id`, when it is kept.
    pub fn outcome(&self, id: RequestId) -> Option<&Outcome> {
        let at = self
            .outcomes
            .binary_search_by_key(&id, |(id, _)| *id)
            .ok()?;
        Some(&self.outcomes[at].1)
    }

    /// Records the outcome of `id`. A command not recorded yet is added in
    /// order; one that fell out of the bound is not brought back, unless
    /// `add` says it was never queued (a refusal).
    fn record(&mut self, id: RequestId, outcome: Outcome, add: bool) {
        let at = self.outcomes.binary_search_by_key(&id, |(id, _)| *id);
        match at {
            Ok(at) => Arc::make_mut(&mut self.outcomes)[at].1 = outcome,
            Err(at) if add => Arc::make_mut(&mut self.outcomes).insert(at, (id, outcome)),
            Err(_) => return,
        }
        // also when a waiting command settles: while they waited, the
        // list could not shrink
        while self.outcomes.len() > OUTCOMES {
            // a command that waits keeps its place: its outcome is still
            // to come, and a dropped one could not be told from one not
            // published yet. The one just recorded stays too, so a
            // refusal behind a full queue is read once, not lost at once.
            let Some(oldest) = self
                .outcomes
                .iter()
                .position(|(kept, o)| *kept != id && *o != Outcome::Pending)
            else {
                break;
            };
            let (gone, _) = Arc::make_mut(&mut self.outcomes).remove(oldest);
            self.floor = self.floor.max(gone.0);
            self.dropped += 1;
        }
    }

    /// Drops the outcome of `id`, once the UI has acted on it. A command
    /// that still waits is not dropped.
    fn acknowledge(&mut self, id: RequestId) {
        if let Ok(at) = self.outcomes.binary_search_by_key(&id, |(id, _)| *id)
            && self.outcomes[at].1 != Outcome::Pending
        {
            Arc::make_mut(&mut self.outcomes).remove(at);
        }
    }
}

/// The outcomes of commands, per session, sorted by session.
#[derive(Clone, Debug, Default)]
pub struct Requests {
    sessions: Vec<SessionRequests>,
}

impl Requests {
    /// What `session`'s commands have come to; `None` when it sent none
    /// lately.
    pub fn session(&self, session: &SessionKey) -> Option<&SessionRequests> {
        self.sessions
            .binary_search_by(|entry| entry.session.cmp(session))
            .ok()
            .map(|at| &self.sessions[at])
    }

    /// How many commands of `session` wait.
    pub fn pending(&self, session: &SessionKey) -> u32 {
        self.session(session).map_or(0, |entry| entry.pending)
    }

    /// The last command of `session` that failed. It does not say that
    /// another command succeeded or failed: use [`Requests::outcome`].
    pub fn last_error(&self, session: &SessionKey) -> Option<&RequestFailure> {
        self.session(session)?.last_error.as_ref()
    }

    /// What became of command `id` of `session`: `None` when it is not
    /// known (never sent to this session, acknowledged, not published
    /// yet, or dropped for the bound: [`Requests::evicted`] tells the
    /// last).
    pub fn outcome(&self, session: &SessionKey, id: RequestId) -> Option<&Outcome> {
        self.session(session)?.outcome(id)
    }

    /// Whether the outcome of command `id` of `session` was dropped for
    /// the bound before the UI read it: it is not kept and its id is at
    /// or below the highest dropped one. An id that is not kept and
    /// above that has not been published yet, and is not evicted. An id
    /// the UI acknowledged below the floor also answers `true`, so ask
    /// only about a command not acknowledged. What the command did is
    /// unknown then: it may have been accepted or have failed.
    pub fn evicted(&self, session: &SessionKey, id: RequestId) -> bool {
        self.session(session)
            .is_some_and(|entry| entry.outcome(id).is_none() && id.0 <= entry.floor)
    }

    /// What the UI may conclude about command `id` of `session`: the one
    /// question to ask about a command it follows. It folds
    /// [`Requests::outcome`] and [`Requests::evicted`] so that no case is
    /// left out: a caller matches [`Fate`] without a wildcard arm and the
    /// compiler names the case it forgot. Ask only about a command not
    /// acknowledged yet: an acknowledged id below the dropped floor
    /// answers [`Fate::Unknown`].
    pub fn fate(&self, session: &SessionKey, id: RequestId) -> Fate<'_> {
        match self.outcome(session, id) {
            Some(Outcome::Accepted | Outcome::TitleSaved(_) | Outcome::PlanningSaved(_)) => {
                Fate::Accepted
            }
            Some(Outcome::Failed(error)) => Fate::Failed(error),
            None if self.evicted(session, id) => Fate::Unknown,
            // pending, or not published yet: both wait
            Some(Outcome::Pending) | None => Fate::Waiting,
        }
    }

    /// Every session with something to show.
    pub fn sessions(&self) -> &[SessionRequests] {
        &self.sessions
    }
}

/// What happened to a command, on its way to the publisher.
pub(crate) enum Note {
    /// A command was queued: it waits.
    Queued(SessionKey, RequestId),
    /// A queued command was sent and the source accepted it.
    Done(SessionKey, RequestId, Outcome),
    /// The UI has acted on the outcome of a command.
    Acknowledged(SessionKey, RequestId),
    /// A command failed. `counted` says it had been queued, so it no
    /// longer waits; a command refused before queueing was never counted.
    Failed {
        session: SessionKey,
        id: RequestId,
        error: RequestError,
        counted: bool,
    },
}

/// A command waiting its turn in a session's queue.
pub(crate) struct Queued {
    pub(crate) id: RequestId,
    pub(crate) command: Command,
    pub(crate) route: Option<crate::DirectoryRoute>,
    pub(crate) submit: Option<SubmitBinding>,
}

/// Owns the outcomes and publishes them: it takes every note that is
/// waiting, then publishes once.
pub(crate) async fn publish(
    mut notes: UnboundedReceiver<Note>,
    slot: Slot<Requests>,
    cancel: CancellationToken,
) {
    let mut state: FxHashMap<SessionKey, SessionRequests> = FxHashMap::default();
    loop {
        let first = tokio::select! {
            () = cancel.cancelled() => return,
            note = notes.recv() => note,
        };
        let Some(first) = first else { return };
        apply(&mut state, first);
        while let Ok(note) = notes.try_recv() {
            apply(&mut state, note);
        }
        forget_old_errors(&mut state);
        let mut sessions: Vec<SessionRequests> = state.values().cloned().collect();
        sessions.sort_by(|a, b| a.session.cmp(&b.session));
        slot.publish(Arc::new(Requests { sessions }));
    }
}

fn apply(state: &mut FxHashMap<SessionKey, SessionRequests>, note: Note) {
    let session = match &note {
        Note::Queued(session, _) | Note::Done(session, _, _) | Note::Acknowledged(session, _) => {
            session
        }
        Note::Failed { session, .. } => session,
    };
    let entry = state
        .entry(session.clone())
        .or_insert_with(|| SessionRequests::new(session.clone()));
    let pending = |entry: &SessionRequests, by: i64| {
        u32::try_from(i64::from(entry.pending) + by).unwrap_or(0)
    };
    match note {
        Note::Queued(_, id) => {
            entry.pending = pending(entry, 1);
            entry.record(id, Outcome::Pending, true);
        }
        Note::Done(_, id, outcome) => {
            entry.pending = pending(entry, -1);
            entry.record(id, outcome, false);
        }
        Note::Failed {
            id, error, counted, ..
        } => {
            entry.pending = pending(entry, -i64::from(counted));
            entry.record(id, Outcome::Failed(error.clone()), !counted);
            entry.last_error = Some(RequestFailure { id, error });
        }
        Note::Acknowledged(_, id) => entry.acknowledge(id),
    }
}

/// Keeps the errors of the most recent [`KEPT_ERRORS`] sessions that have
/// nothing waiting, and drops the rest, so the state cannot grow with the
/// sessions a long run touched.
fn forget_old_errors(state: &mut FxHashMap<SessionKey, SessionRequests>) {
    let idle = state.values().filter(|e| e.pending == 0).count();
    if idle <= KEPT_ERRORS {
        return;
    }
    let mut idle: Vec<(RequestId, SessionKey)> = state
        .values()
        .filter(|e| e.pending == 0)
        .map(|e| {
            (
                e.outcomes
                    .last()
                    .map(|(id, _)| *id)
                    .max(e.last_error.as_ref().map(|f| f.id))
                    .unwrap_or(RequestId(0)),
                e.session.clone(),
            )
        })
        .collect();
    idle.sort();
    let drop_count = idle.len() - KEPT_ERRORS;
    for (_, session) in idle.into_iter().take(drop_count) {
        state.remove(&session);
    }
}

/// What the follow forgets when `command` fails: the input of a submit,
/// the removal of a discard.
pub(crate) fn undo(command: &Command) -> Option<Local> {
    match command {
        Command::Submit { id, .. }
        | Command::Steer { id, .. }
        | Command::PlanQueue { id, .. }
        | Command::ImplementPlan { id, .. } => Some(Local::Unsent(id.clone())),
        Command::Discard { input } => Some(Local::Kept(input.clone())),
        _ => None,
    }
}

/// A refusal for another client's control, with the client the session's
/// snapshot names: the server's refusal does not.
fn named(error: RequestError, snap: &Slot<SessionSnap>) -> RequestError {
    match error {
        RequestError::NotController { controller } if controller.is_empty() => {
            RequestError::NotController {
                controller: Arc::clone(&snap.load().controller.client),
            }
        }
        other => other,
    }
}

fn planning_outcome(receipt: Option<ev_protocol::command::Accepted>) -> Outcome {
    receipt.map_or(Outcome::Accepted, |receipt| {
        Outcome::PlanningSaved(Arc::new(receipt))
    })
}

fn title_outcome(title: Option<ev_protocol::command::TitleEdit>) -> Outcome {
    title.map_or(Outcome::Accepted, |title| {
        Outcome::TitleSaved(Arc::new(title))
    })
}

async fn deliver(
    source: &dyn Source,
    session: &SessionKey,
    command: Command,
    submit: Option<SubmitBinding>,
    route: Option<crate::DirectoryRoute>,
) -> Result<Outcome, RequestError> {
    // A pinned start route can retire while the command waits in the queue.
    // Refuse before dispatch, including sources that handle bound writes separately.
    if route.as_ref().is_some_and(|route| !route.is_current()) {
        return Err(RequestError::new(
            "The original session connection changed. Reopen the session before sending.",
        ));
    }
    if let Some(binding) = submit {
        source
            .request_submit(session.clone(), command, binding)
            .await
            .map(planning_outcome)
    } else if let Command::Planning { enabled } = command {
        source
            .request_planning(session.clone(), enabled)
            .await
            .map(planning_outcome)
    } else if let Some(route) = route {
        source
            .request_on_route(session.clone(), command, route)
            .await
            .map(title_outcome)
    } else if command.guarded_title() {
        source
            .request_with_title_receipt(session.clone(), command)
            .await
            .map(title_outcome)
    } else {
        source
            .request(session.clone(), command)
            .await
            .map(|()| Outcome::Accepted)
    }
}

/// Sends one session's commands to the source, in order, until the follow
/// is cancelled or its queue is dropped.
pub(crate) async fn worker(
    session: SessionKey,
    source: Arc<dyn Source>,
    snap: Slot<SessionSnap>,
    mut queue: Receiver<Queued>,
    cancel: CancellationToken,
    notes: UnboundedSender<Note>,
    locals: UnboundedSender<Local>,
) {
    let closed = || RequestError::new("the session was closed");
    let cut =
        || RequestError::Uncertain("the session was closed; it may have been accepted".into());
    loop {
        let queued = tokio::select! {
            biased;
            () = cancel.cancelled() => None,
            queued = queue.recv() => queued,
        };
        let Some(Queued {
            id,
            command,
            route,
            submit,
        }) = queued
        else {
            break;
        };
        let undo = undo(&command);
        // the cancelled follow ends a request that may have left: for a
        // command that acts without being seen, that is not a refusal
        let open = command.may_act_unseen();
        let binding = command.is_input().then(|| submit.clone()).flatten();
        let send = deliver(&*source, &session, command, submit, route);
        let mut outcome = tokio::select! {
            () = cancel.cancelled() => Err(if open { cut() } else { closed() }),
            outcome = send => outcome,
        };
        if let Some(binding) = binding {
            outcome = outcome.map_err(|error| binding.failed(error));
            if outcome.is_ok() {
                binding.0.may_be_accepted.store(true, Ordering::Release);
            }
        }
        if let Err(error) = &outcome {
            // the follow shows no input that the server does not hold; an
            // input it may hold stays, marked, until the events say
            let local = match undo {
                Some(Local::Unsent(id)) if error.is_uncertain() => Some(Local::Unconfirmed(id)),
                other => other,
            };
            if let Some(local) = local {
                let _ = locals.send(local);
            }
        }
        let note = match outcome {
            Ok(outcome) => Note::Done(session.clone(), id, outcome),
            Err(error) => Note::Failed {
                session: session.clone(),
                id,
                error: named(error, &snap),
                counted: true,
            },
        };
        let _ = notes.send(note);
    }
    // what is still queued will never be sent.
    queue.close();
    while let Ok(Queued {
        id,
        command,
        submit,
        ..
    }) = queue.try_recv()
    {
        if let Some(local) = undo(&command) {
            let _ = locals.send(local);
        }
        let prior_input = command.is_input().then_some(submit).flatten();
        let _ = notes.send(Note::Failed {
            session: session.clone(),
            id,
            error: prior_input.map_or_else(closed, |binding| binding.failed(closed())),
            counted: true,
        });
    }
}
