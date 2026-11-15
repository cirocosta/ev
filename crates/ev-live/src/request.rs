//! Commands from the UI, and how their outcomes come back.
//!
//! Contract: `Hub::request` never blocks. It numbers the command
//! ([`RequestId`]) and queues it to the runtime, where one worker per
//! session sends that session's commands to the source in the order they
//! were made; sessions do not wait for each other. A command changes no
//! transcript: the session's rows change only when the server's event
//! arrives through the follow. What a command did is published in a
//! [`Requests`] snapshot: how many commands of each session are waiting,
//! and the last that failed, with its id.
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

use std::fmt;
use std::sync::Arc;

use ev_protocol::Reply;
use rustc_hash::FxHashMap;
use tokio::sync::mpsc::Receiver;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio_util::sync::CancellationToken;

use crate::directory::SessionKey;
use crate::session::SessionSnap;
use crate::slot::Slot;
use crate::source::Source;

/// Commands one session queues before the next is refused.
pub(crate) const QUEUE: usize = 64;
/// Sessions whose last error is kept once nothing of theirs waits.
const KEPT_ERRORS: usize = 256;

/// What the UI asks of a session.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Sends input; the server accepts an input `id` once.
    Submit {
        text: String,
        id: String,
        mode: SubmitMode,
    },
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
    /// Cancels the running turn (`turn` empty: whichever runs).
    Interrupt { turn: String },
    /// Takes control of the session from whoever has it. It is the only
    /// command that takes control: a command refused with
    /// [`RequestError::NotController`] is never claimed and sent again
    /// for the user, who confirms first and then sends `Claim` and the
    /// command again.
    Claim,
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

/// Why a command failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestError {
    /// The command was refused or could not be sent, with the server's
    /// words or ours.
    Failed(Arc<str>),
    /// Another client controls the session, so the server refused the
    /// command. Nothing was claimed and the command was not sent again:
    /// taking control from that client is the user's decision, made
    /// with [`Command::Claim`] after the user confirms it. `controller`
    /// is that client's id as the session's snapshot last showed it,
    /// empty when the session had not said.
    NotController { controller: Arc<str> },
}

impl RequestError {
    /// A failure with `message`.
    pub fn new(message: &str) -> Self {
        Self::Failed(message.into())
    }

    /// Whether another client's control refused the command.
    pub fn is_not_controller(&self) -> bool {
        matches!(self, Self::NotController { .. })
    }
}

impl fmt::Display for RequestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Failed(message) => f.write_str(message),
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

/// What the commands of one session have come to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionRequests {
    pub session: SessionKey,
    /// Commands accepted and not finished.
    pub pending: u32,
    /// The last one that failed, until another fails.
    pub last_error: Option<RequestFailure>,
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

    /// The last command of `session` that failed.
    pub fn last_error(&self, session: &SessionKey) -> Option<&RequestFailure> {
        self.session(session)?.last_error.as_ref()
    }

    /// Every session with something to show.
    pub fn sessions(&self) -> &[SessionRequests] {
        &self.sessions
    }
}

/// What happened to a command, on its way to the publisher.
pub(crate) enum Note {
    /// A command was queued: it waits.
    Queued(SessionKey),
    /// A queued command was sent and the source accepted it.
    Done(SessionKey),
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
    let (session, counted, error) = match note {
        Note::Queued(session) => (session, 1i64, None),
        Note::Done(session) => (session, -1, None),
        Note::Failed {
            session,
            id,
            error,
            counted,
        } => (
            session,
            -i64::from(counted),
            Some(RequestFailure { id, error }),
        ),
    };
    let entry = state
        .entry(session.clone())
        .or_insert_with(|| SessionRequests {
            session,
            pending: 0,
            last_error: None,
        });
    entry.pending = u32::try_from(i64::from(entry.pending) + counted).unwrap_or(0);
    if error.is_some() {
        entry.last_error = error;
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
                e.last_error.as_ref().map_or(RequestId(0), |f| f.id),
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

/// Sends one session's commands to the source, in order, until the follow
/// is cancelled or its queue is dropped.
pub(crate) async fn worker(
    session: SessionKey,
    source: Arc<dyn Source>,
    snap: Slot<SessionSnap>,
    mut queue: Receiver<Queued>,
    cancel: CancellationToken,
    notes: UnboundedSender<Note>,
) {
    let closed = || RequestError::new("the session was closed");
    loop {
        let queued = tokio::select! {
            biased;
            () = cancel.cancelled() => None,
            queued = queue.recv() => queued,
        };
        let Some(Queued { id, command }) = queued else {
            break;
        };
        let outcome = tokio::select! {
            () = cancel.cancelled() => Err(closed()),
            outcome = source.request(session.clone(), command) => outcome,
        };
        let note = match outcome {
            Ok(()) => Note::Done(session.clone()),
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
    while let Ok(Queued { id, .. }) = queue.try_recv() {
        let _ = notes.send(Note::Failed {
            session: session.clone(),
            id,
            error: closed(),
            counted: true,
        });
    }
}
