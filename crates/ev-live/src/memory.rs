//! A memory panel's facts: those of one scope (a session, a machine, a
//! project) as one published snapshot, built on the runtime, and the
//! changes a person makes to them. Ported from the old viewer's panel
//! (`144c5067:crates/ev-view/src/memory.rs`).
//!
//! Contract, where each part comes from:
//!
//! - **The listing**: a [`MemoryListWatch`] asks the scope's server for
//!   its facts (`GET /v1/memory/facts`, a session's with the forgotten
//!   ones) and for the open proposals of consolidation
//!   (`GET /v1/memory/proposals`), keeps them, and builds the rows. After
//!   the first listing it follows the store (`/v1/memory/watch`) from the
//!   listing's sequence number and lists again, once changes settle
//!   ([`SETTLE`]), after each version that may change what the panel
//!   shows and after a reconnection. A listing that fails keeps the rows
//!   of the last one and says why, and is tried again after a delay that
//!   doubles from half a second to half a minute (the follow's own
//!   backoff), until the panel leaves.
//! - **A session's rows** come from what the session met
//!   ([`SessionFacts::memory`](crate::SessionFacts), handed in with
//!   [`MemoryListWatch::set_uses`]): each fact it met, as the store keeps
//!   it now, or as it met it with what became of it (forgotten since,
//!   replaced by consolidation); then its own facts it did not meet.
//! - **A change** ([`MemoryListWatch::act`]) goes to the scope's server
//!   on the runtime. The fact the server answers is applied to the rows
//!   and published before `done` runs, so the window that hears the
//!   answer already has the rows that follow it; the store is listed
//!   again after. A write whose answer was lost is "uncertain"
//!   ([`RequestError::Uncertain`]), never a refusal, and is listed again
//!   too.
//!
//! The UI reads `rows` by index and never sorts, filters or formats them:
//! the words of each row's second line are made here.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use ev_client::{FactChange, FactDraft, MemoryList, Proposal, Tidy};
use ev_protocol::{Fact, LEVEL_MACHINE, LEVEL_PROJECT, LEVEL_SESSION, MemoryUse, Version};
use rustc_hash::FxHashMap;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::MemoryConnection;
use crate::directory::SessionKey;
use crate::request::{MemoryAnswer, MemoryEvent, MemoryRequest, RequestError};
use crate::slot::{Slot, Wakes};
use crate::source::Source;

/// The most queued or active changes of one panel, including changes
/// waiting for its initial binding. Overflow is definitely not sent.
pub const MEMORY_PENDING: usize = 32;

/// How long the panel waits after a change before it lists again, so a
/// burst of changes costs one listing (the old panel's `SETTLE`).
pub const SETTLE: Duration = Duration::from_millis(120);

/// Whose facts a panel shows.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum MemoryScope {
    /// What a session met and wrote, and its own facts.
    Session(SessionKey),
    /// The facts of a machine.
    Machine(Arc<str>),
    /// A project's facts, by its key, on the machine that keeps them.
    Project { machine: Arc<str>, key: Arc<str> },
}

impl MemoryScope {
    /// The machine whose store holds the facts.
    pub fn machine(&self) -> &Arc<str> {
        match self {
            Self::Session(key) => &key.machine,
            Self::Machine(machine) | Self::Project { machine, .. } => machine,
        }
    }

    /// The level a fact added here takes.
    pub fn level(&self) -> &'static str {
        match self {
            Self::Session(_) => LEVEL_SESSION,
            Self::Machine(_) => LEVEL_MACHINE,
            Self::Project { .. } => LEVEL_PROJECT,
        }
    }

    /// The session of a session's panel.
    pub fn session(&self) -> Option<&SessionKey> {
        match self {
            Self::Session(key) => Some(key),
            _ => None,
        }
    }
}

/// What became of a fact a session met.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Gone {
    /// The store keeps it.
    No,
    /// A person or the model forgot it since.
    Forgotten,
    /// Consolidation merged it into the fact with this id.
    Replaced(Arc<str>),
}

/// The way back a row offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recover {
    None,
    /// "Restore": a fact the session met was forgotten since.
    Restore,
    /// "Undo": consolidation's last change of `fact` (a merge or a
    /// rewrite), which brings back the facts it merged into it.
    UndoMerge {
        fact: Arc<str>,
        merged: Arc<[String]>,
    },
}

/// One fact as the panel shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryRow {
    pub fact: Arc<Fact>,
    /// The fact's text as it shows: its inline Markdown without the
    /// marks; the text as written when it has none.
    pub words: Arc<str>,
    /// The spans of code and emphasis over `words`.
    pub spans: Arc<[crate::row::Span]>,
    pub gone: Gone,
    /// The row's second line: how the session met the fact, what became
    /// of it, who wrote it, consolidation's reason; empty for none.
    pub note: Arc<str>,
    /// The words at the start of `note` that name where the session met
    /// the fact ("Recalled in this session"), which jump there; empty for
    /// none.
    pub link: &'static str,
    pub recover: Recover,
}

/// A change consolidation suggests, as the panel shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    /// The proposal's id, which a decision names.
    pub id: Arc<str>,
    /// `Suggested: Move to <level>` or `Suggested: Forget`.
    pub title: Arc<str>,
    /// The fact's text and why.
    pub text: Arc<str>,
    pub reason: Arc<str>,
}

/// The facts of a scope, immutable and shared.
#[derive(Clone, Debug, Default)]
pub struct MemorySnap {
    /// The actual endpoint shared by this watch's reads and writes.
    pub connection: Option<Arc<MemoryConnection>>,
    /// The store has answered once: until then `rows` are only what a
    /// session's log says.
    pub listed: bool,
    pub rows: Arc<[MemoryRow]>,
    pub suggestions: Arc<[Suggestion]>,
    /// Why the store could not be listed, with the rows of the last
    /// listing kept.
    pub error: Option<Arc<str>>,
    /// Why live updates stopped. A relist does not restart the watch.
    pub watch_error: Option<Arc<str>>,
    /// The session's project, or the project of the page; empty for none.
    pub project: Arc<str>,
    /// The machine's name as its store says it.
    pub machine: Arc<str>,
    /// Counts the snapshots built.
    pub built: u64,
}

/// A change a person makes in a panel.
#[derive(Clone, Debug)]
pub enum MemoryAct {
    /// Adds a fact at the scope's level.
    Remember { text: String },
    /// Writes a fact's new text.
    Edit { fact: Arc<Fact>, text: String },
    /// Forgets a fact: the store marks it, it does not erase it.
    Forget { fact: Arc<Fact> },
    /// Brings back a forgotten fact: Undo of a forget, or Restore.
    Restore { fact: Arc<Fact> },
    /// Moves a fact to `level`; to a project, `project`.
    Move {
        fact: Arc<Fact>,
        level: &'static str,
        project: Arc<str>,
    },
    /// Accepts or rejects a proposal of consolidation.
    Decide { id: Arc<str>, accept: bool },
    /// Undoes consolidation's last change of `fact` and brings back the
    /// facts it merged into it.
    UndoMerge {
        fact: Arc<str>,
        merged: Arc<[String]>,
    },
}

/// How a change ended: the fact as the server answered it (none for a
/// decision), or why not.
pub type MemoryDone = Result<Option<Arc<Fact>>, RequestError>;

/// The caller's `done`, called exactly once: with the change's end, or,
/// when that end is dropped unread (a runtime that shut down drops the
/// change's future), definitely not sent before dispatch or uncertain
/// after dispatch.
struct Done {
    callback: Option<Box<dyn FnOnce(MemoryDone) + Send>>,
    dispatched: bool,
}

impl Done {
    #[cfg(test)]
    fn new(done: impl FnOnce(MemoryDone) + Send + 'static) -> Self {
        Self {
            callback: Some(Box::new(done)),
            dispatched: true,
        }
    }

    fn queued(done: impl FnOnce(MemoryDone) + Send + 'static) -> Self {
        Self {
            callback: Some(Box::new(done)),
            dispatched: false,
        }
    }

    fn finish(mut self, answer: MemoryDone) {
        if let Some(done) = self.callback.take() {
            done(answer);
        }
    }
}

impl Drop for Done {
    fn drop(&mut self) {
        if let Some(done) = self.callback.take() {
            done(Err(if self.dispatched {
                RequestError::Uncertain(
                    "the change ended without an answer; it may have been made".into(),
                )
            } else {
                RequestError::new("the memory change ended before dispatch; it was not sent")
            }));
        }
    }
}

/// What reaches the task besides the uses.
enum Nudge {
    /// List again once changes settle.
    Refresh,
    /// A change ended: apply its fact, publish, then tell the caller.
    Applied(MemoryDone, Done),
}

/// A memory panel's watch: see the module. Dropping it ends its task; a
/// change already sent still ends, and its `done` still runs.
pub struct MemoryListWatch {
    slot: Slot<MemorySnap>,
    scope: MemoryScope,
    uses: watch::Sender<Arc<[MemoryUse]>>,
    nudges: mpsc::UnboundedSender<Nudge>,
    binding: Slot<Binding>,
    admission: Arc<Mutex<Admission>>,
    pending: Arc<tokio::sync::Semaphore>,
    handle: Handle,
    cancel: CancellationToken,
}

/// The dispatch boundary and stop share this lock; snapshots only observe it.
#[derive(Default)]
struct Admission {
    stopped: bool,
    connection: Option<Arc<MemoryConnection>>,
}

#[derive(Clone, Default)]
enum Binding {
    #[default]
    Connecting,
    Ready(Arc<MemoryConnection>),
    Failed(RequestError),
}

impl Drop for MemoryListWatch {
    fn drop(&mut self) {
        self.stop_binding();
    }
}

impl MemoryListWatch {
    pub(crate) fn start(
        source: Arc<dyn Source>,
        tasks: &TaskTracker,
        handle: &Handle,
        wakes: &Wakes,
        cancel: CancellationToken,
        scope: MemoryScope,
    ) -> Self {
        Self::start_bound(source, tasks, handle, wakes, cancel, scope, None)
    }

    pub(crate) fn start_bound(
        source: Arc<dyn Source>,
        tasks: &TaskTracker,
        handle: &Handle,
        wakes: &Wakes,
        cancel: CancellationToken,
        scope: MemoryScope,
        connection: Option<Arc<MemoryConnection>>,
    ) -> Self {
        let slot = Slot::new(Arc::new(MemorySnap::default()), wakes);
        let binding = Slot::new(Arc::new(Binding::Connecting), wakes);
        let admission = Arc::new(Mutex::new(Admission::default()));
        // a watch exists while its panel is on screen: its slot wakes the
        // window from the first listing on
        slot.watch(true);
        let (uses, uses_rx) = watch::channel::<Arc<[MemoryUse]>>(Arc::from(Vec::new()));
        let (nudges, inbox) = mpsc::unbounded_channel();
        tasks.spawn_on(
            run(
                source,
                scope.clone(),
                slot.clone(),
                uses_rx,
                inbox,
                cancel.clone(),
                (binding.clone(), connection, Arc::clone(&admission)),
            ),
            handle,
        );
        Self {
            slot,
            scope,
            uses,
            nudges,
            binding,
            admission,
            pending: Arc::new(tokio::sync::Semaphore::new(MEMORY_PENDING)),
            handle: handle.clone(),
            cancel,
        }
    }

    /// The newest snapshot of the panel.
    pub fn slot(&self) -> &Slot<MemorySnap> {
        &self.slot
    }

    pub fn scope(&self) -> &MemoryScope {
        &self.scope
    }

    /// Closes binding and dispatch admission before canceling the watch.
    /// Some is the actual capability finalized before stop. None proves
    /// this watch never acquired one and cannot dispatch afterward.
    /// Dispatched operations retain their capability and still finish.
    pub fn stop_binding(&self) -> Option<Arc<MemoryConnection>> {
        let connection = {
            let mut admission = self
                .admission
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            admission.stopped = true;
            admission.connection.clone()
        };
        self.cancel.cancel();
        connection
    }

    /// The actual binding, or a definite failure to acquire it. None
    /// means acquisition still runs; it says nothing about a new route.
    pub fn connection(&self) -> Option<Result<Arc<MemoryConnection>, RequestError>> {
        if let Some(connection) = self
            .admission
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .connection
            .clone()
        {
            return Some(Ok(connection));
        }
        match &*self.binding.load() {
            Binding::Connecting => None,
            Binding::Ready(connection) => Some(Ok(Arc::clone(connection))),
            Binding::Failed(error) => Some(Err(error.clone())),
        }
    }

    /// Hands in what the session met, as its newest facts say. The same
    /// allocation as the last one costs nothing.
    pub fn set_uses(&self, uses: &Arc<[MemoryUse]>) {
        self.uses.send_if_modified(|current| {
            let changed = !Arc::ptr_eq(current, uses);
            if changed {
                *current = Arc::clone(uses);
            }
            changed
        });
    }

    /// Lists the store again, once changes settle.
    pub fn refresh(&self) {
        let _ = self.nudges.send(Nudge::Refresh);
    }

    /// Sends `act` to the scope's server and calls `done` from a runtime
    /// thread with how it ended, after the snapshot that follows it was
    /// published, exactly once on every path: a panel that left meanwhile
    /// still hears it. It returns at once.
    pub fn act(&self, act: MemoryAct, done: impl FnOnce(MemoryDone) + Send + 'static) {
        let (binding, scope, nudges, cancel) = (
            self.binding.clone(),
            self.scope.clone(),
            self.nudges.clone(),
            self.cancel.clone(),
        );
        let admission = Arc::clone(&self.admission);
        let mut done = Done::queued(done);
        let permit = Arc::clone(&self.pending).try_acquire_owned();
        self.handle.spawn(async move {
            let Ok(_permit) = permit else {
                done.finish(Err(RequestError::new(
                    "too many pending memory changes; this change was not sent",
                )));
                return;
            };
            let connection = loop {
                if cancel.is_cancelled() {
                    done.finish(Err(RequestError::new(
                        "the panel closed before dispatch; this change was not sent",
                    )));
                    return;
                }
                let selected = {
                    let admission = admission.lock().unwrap_or_else(PoisonError::into_inner);
                    if admission.stopped {
                        Err(())
                    } else {
                        Ok(admission.connection.as_ref().map(|connection| {
                            done.dispatched = true;
                            Arc::clone(connection)
                        }))
                    }
                };
                match selected {
                    Ok(Some(connection)) => break connection,
                    Err(()) => {
                        done.finish(Err(RequestError::new(
                            "the memory watch stopped before dispatch; this change was not sent",
                        )));
                        return;
                    }
                    Ok(None) => {}
                }
                let (state, generation) = binding.load_with_generation();
                match &*state {
                    Binding::Ready(_) => continue,
                    Binding::Failed(error) => {
                        done.finish(Err(RequestError::new(&format!(
                            "{error}; this change was not sent"
                        ))));
                        return;
                    }
                    Binding::Connecting => {}
                }
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => {},
                    () = binding.changed(generation) => {},
                }
            };
            let answer = perform(&connection, &scope, act).await;
            // the task publishes the fact and calls `done`; a task that
            // ended (the panel left) has closed its inbox, and leaves
            // `done` to this one
            if let Err(mpsc::error::SendError(Nudge::Applied(answer, done))) =
                nudges.send(Nudge::Applied(answer, done))
            {
                done.finish(answer);
            }
        });
    }
}

/// The session a change names: a session fact's own, or the session of
/// the panel it was made in.
fn session_of(scope: &MemoryScope, fact: &Fact) -> String {
    if fact.level == LEVEL_SESSION {
        return fact.scope.clone();
    }
    scope
        .session()
        .map(|key| key.id.to_string())
        .unwrap_or_default()
}

async fn ask(
    source: &MemoryConnection,
    _machine: &Arc<str>,
    request: MemoryRequest,
) -> Result<MemoryAnswer, RequestError> {
    source.request(request).await
}

async fn change(
    source: &MemoryConnection,
    machine: &Arc<str>,
    id: &str,
    change: FactChange,
) -> Result<Arc<Fact>, RequestError> {
    let request = MemoryRequest::Change {
        id: id.to_owned(),
        change,
    };
    match ask(source, machine, request).await? {
        MemoryAnswer::Fact(fact) => Ok(fact),
        _ => Err(RequestError::Uncertain(
            "the store answered something else; the change may have been made".into(),
        )),
    }
}

/// Runs one change on the scope's server.
async fn perform(source: &MemoryConnection, scope: &MemoryScope, act: MemoryAct) -> MemoryDone {
    let machine = scope.machine();
    let fact = |fact: Arc<Fact>| Ok(Some(fact));
    match act {
        MemoryAct::Remember { text } => {
            let draft = FactDraft {
                level: scope.level().into(),
                scope: match scope {
                    MemoryScope::Session(key) => key.id.to_string(),
                    MemoryScope::Project { key, .. } => key.to_string(),
                    MemoryScope::Machine(_) => String::new(),
                },
                text,
                pinned: false,
            };
            match ask(source, machine, MemoryRequest::Add(draft)).await? {
                MemoryAnswer::Fact(added) => fact(added),
                _ => Err(RequestError::Uncertain(
                    "the store answered something else; the fact may have been added".into(),
                )),
            }
        }
        MemoryAct::Edit { fact: f, text } => {
            let edit = FactChange {
                text: Some(text),
                session: session_of(scope, &f),
                ..FactChange::default()
            };
            change(source, machine, &f.id, edit).await.and_then(fact)
        }
        MemoryAct::Forget { fact: f } | MemoryAct::Restore { fact: f } if f.id.is_empty() => {
            Err(RequestError::new("the fact has no id"))
        }
        MemoryAct::Forget { fact: f } => {
            let forget = FactChange {
                forgotten: Some(true),
                session: session_of(scope, &f),
                ..FactChange::default()
            };
            change(source, machine, &f.id, forget).await.and_then(fact)
        }
        MemoryAct::Restore { fact: f } => {
            let restore = FactChange {
                forgotten: Some(false),
                session: session_of(scope, &f),
                ..FactChange::default()
            };
            change(source, machine, &f.id, restore).await.and_then(fact)
        }
        MemoryAct::Move {
            fact: f,
            level,
            project,
        } => {
            let mut session = session_of(scope, &f);
            // a fact moved into a session belongs to the panel's
            if level == LEVEL_SESSION
                && let Some(key) = scope.session()
            {
                session = key.id.to_string();
            }
            let to = FactChange {
                level: level.into(),
                scope: if level == LEVEL_PROJECT {
                    project.to_string()
                } else {
                    String::new()
                },
                session,
                ..FactChange::default()
            };
            change(source, machine, &f.id, to).await.and_then(fact)
        }
        MemoryAct::Decide { id, accept } => {
            let request = MemoryRequest::Decide {
                id: id.to_string(),
                accept,
            };
            ask(source, machine, request).await.map(|_| None)
        }
        MemoryAct::UndoMerge { fact: id, merged } => undo_merge(source, scope, &id, &merged).await,
    }
}

/// Brings back the version of `id` before consolidation's last change,
/// and the facts it merged into it, as the old panel's `undo_tidy`: only
/// the routine's own change is undone, not a later one.
async fn undo_merge(
    source: &MemoryConnection,
    scope: &MemoryScope,
    id: &str,
    merged: &[String],
) -> MemoryDone {
    let machine = scope.machine();
    let session = scope
        .session()
        .map(|key| key.id.to_string())
        .unwrap_or_default();
    let request = MemoryRequest::History {
        id: id.to_owned(),
        session: session.clone(),
    };
    let MemoryAnswer::Versions(versions) = ask(source, machine, request).await? else {
        return Err(RequestError::new("the store answered something else"));
    };
    let last = versions.last().filter(|v| !v.by.routine.is_empty());
    let before = versions.iter().rev().nth(1).and_then(|v| v.fact.updated);
    let (Some(_), Some(before)) = (last, before) else {
        return Err(RequestError::new(
            "the fact changed after consolidation; nothing was undone",
        ));
    };
    let mut wrote = false;
    for other in merged {
        let restore = FactChange {
            forgotten: Some(false),
            reason: "undo a merge".into(),
            ..FactChange::default()
        };
        if let Err(error) = change(source, machine, other, restore).await {
            return Err(partly(error, wrote));
        }
        wrote = true;
    }
    let revert = FactChange {
        revert: Some(before),
        session,
        ..FactChange::default()
    };
    match change(source, machine, id, revert).await {
        Ok(fact) => Ok(Some(fact)),
        Err(error) => Err(partly(error, wrote)),
    }
}

/// A failure after part of a change was made: never a clean refusal.
fn partly(error: RequestError, wrote: bool) -> RequestError {
    if wrote && !error.is_uncertain() {
        RequestError::Uncertain(
            format!("{error}; the merged facts were brought back but the fact was not")
                .as_str()
                .into(),
        )
    } else {
        error
    }
}

/// The store as the last listing said.
#[derive(Default)]
struct Listing {
    /// The kept facts by id; forgotten ones are left out.
    current: FxHashMap<String, Arc<Fact>>,
    /// Their order as listed: pinned first, then newest.
    order: Vec<String>,
    tidied: HashMap<String, Tidy>,
    replaced: HashMap<String, String>,
    project: Arc<str>,
    machine: Arc<str>,
}

/// What the task keeps between listings.
struct Builder {
    connection: Option<Arc<MemoryConnection>>,
    scope: MemoryScope,
    uses: Arc<[MemoryUse]>,
    listing: Option<Listing>,
    proposals: Vec<Proposal>,
    watch_error: Option<Arc<str>>,
    error: Option<Arc<str>>,
    built: u64,
}

impl Builder {
    fn new(scope: MemoryScope) -> Self {
        Self {
            connection: None,
            scope,
            uses: Arc::from(Vec::new()),
            listing: None,
            proposals: Vec::new(),
            watch_error: None,
            error: None,
            built: 0,
        }
    }

    /// The session's project as the store says it; a project page knows
    /// its own before the store says.
    fn project(&self) -> Arc<str> {
        match (&self.listing, &self.scope) {
            (Some(l), _) if !l.project.is_empty() => Arc::clone(&l.project),
            (_, MemoryScope::Project { key, .. }) => Arc::clone(key),
            _ => Arc::from(""),
        }
    }

    /// Takes a listing the store answered.
    fn take(&mut self, mut list: MemoryList) {
        let facts = std::mem::take(&mut list.facts);
        let mut listing = Listing {
            tidied: std::mem::take(&mut list.tidied),
            replaced: std::mem::take(&mut list.replaced),
            project: list.project.as_str().into(),
            machine: list.machine.as_str().into(),
            ..Listing::default()
        };
        // a session's listing holds forgotten facts, to tell what became
        // of those it met; only kept facts show as kept
        for fact in facts.into_iter().filter(|f| !f.forgotten) {
            listing.order.push(fact.id.clone());
            listing.current.insert(fact.id.clone(), Arc::new(fact));
        }
        self.listing = Some(listing);
        self.error = None;
    }

    /// Whether `fact` belongs to the facts of the scope.
    fn in_scope(&self, fact: &Fact) -> bool {
        match &self.scope {
            MemoryScope::Session(key) => match fact.level.as_str() {
                LEVEL_SESSION => *fact.scope == *key.id,
                LEVEL_PROJECT => *fact.scope == *self.project(),
                LEVEL_MACHINE => true,
                _ => false,
            },
            MemoryScope::Machine(_) => fact.level == LEVEL_MACHINE,
            MemoryScope::Project { key, .. } => fact.level == LEVEL_PROJECT && *fact.scope == **key,
        }
    }

    /// Applies a fact the server answered for a change: it takes its
    /// place, or leaves when it was forgotten or moved away. A new fact
    /// goes after the pinned ones, as the newest.
    fn apply(&mut self, fact: &Arc<Fact>) {
        let keep = !fact.forgotten && self.in_scope(fact);
        let Some(listing) = self.listing.as_mut() else {
            return;
        };
        let known = listing.current.contains_key(&fact.id);
        if keep {
            if !known {
                let at = listing
                    .order
                    .iter()
                    .position(|id| listing.current.get(id).is_none_or(|f| !f.pinned))
                    .unwrap_or(listing.order.len());
                listing.order.insert(at, fact.id.clone());
            }
            listing.current.insert(fact.id.clone(), Arc::clone(fact));
        } else if known {
            listing.current.remove(&fact.id);
            listing.order.retain(|id| *id != fact.id);
        }
    }

    fn has_fact(&self, id: &str) -> bool {
        self.listing
            .as_ref()
            .is_some_and(|l| l.current.contains_key(id))
    }

    /// Whether a proposal is about a fact of this panel.
    fn concerns(&self, p: &Proposal) -> bool {
        match &self.scope {
            MemoryScope::Session(key) => *p.session == *key.id,
            MemoryScope::Project { key, .. } => *p.scope == **key || self.has_fact(&p.fact),
            MemoryScope::Machine(_) => p.level == LEVEL_MACHINE || self.has_fact(&p.fact),
        }
    }

    /// Whether a version the store wrote may change what the panel shows.
    fn concerns_version(&self, v: &Version) -> bool {
        self.has_fact(&v.fact.id)
            || self.uses.iter().any(|u| u.fact.id == v.fact.id)
            || match &self.scope {
                MemoryScope::Project { key, .. } => *v.fact.scope == **key,
                MemoryScope::Machine(_) => v.fact.level == LEVEL_MACHINE,
                MemoryScope::Session(key) => {
                    v.fact.level == LEVEL_MACHINE
                        || *v.fact.scope == *self.project()
                        || *v.fact.scope == *key.id
                }
            }
    }

    /// Whether the uses name a fact the listing lacks or knows otherwise:
    /// the store is listed again then.
    fn uses_stale(&self) -> bool {
        let Some(listing) = &self.listing else {
            return false;
        };
        self.uses.iter().any(|u| {
            listing
                .current
                .get(&u.fact.id)
                .is_none_or(|f| f.text != u.fact.text || f.level != u.fact.level)
        })
    }

    fn snapshot(&mut self) -> MemorySnap {
        self.built += 1;
        let rows = match &self.scope {
            MemoryScope::Session(key) => self.session_rows(&key.id),
            _ => self.scope_rows(),
        };
        let suggestions = self
            .proposals
            .iter()
            .filter(|p| self.concerns(p))
            .map(|p| Suggestion {
                id: p.id.as_str().into(),
                title: match p.kind.as_str() {
                    "promote" => format!("Suggested: Move to {}", p.level).into(),
                    _ => "Suggested: Forget".into(),
                },
                text: p.text.as_str().into(),
                reason: p.reason.as_str().into(),
            })
            .collect();
        let (machine, project) = (
            self.listing
                .as_ref()
                .map(|l| Arc::clone(&l.machine))
                .unwrap_or_default(),
            self.project(),
        );
        MemorySnap {
            connection: self.connection.clone(),
            listed: self.listing.is_some(),
            rows: rows.into(),
            suggestions,
            error: self.error.clone(),
            watch_error: self.watch_error.clone(),
            project,
            machine,
            built: self.built,
        }
    }

    /// Consolidation's reason and its way back, for a fact it changed.
    fn tidy(&self, id: &str) -> Option<(&Tidy, Recover)> {
        let tidy = self.listing.as_ref()?.tidied.get(id)?;
        Some((
            tidy,
            Recover::UndoMerge {
                fact: id.into(),
                merged: tidy.merged.clone().into(),
            },
        ))
    }

    /// A session's rows: the facts it met, in the order it met them, each
    /// as it is now, then its own facts that it did not meet in its log.
    /// Facts forgotten since are marked once the store has answered.
    fn session_rows(&self, session: &str) -> Vec<MemoryRow> {
        let empty = FxHashMap::default();
        let current = self.listing.as_ref().map_or(&empty, |l| &l.current);
        let replaced = self.listing.as_ref().map(|l| &l.replaced);
        let mut rows = Vec::with_capacity(self.uses.len());
        let mut met = rustc_hash::FxHashSet::default();
        for u in self.uses.iter() {
            met.insert(u.fact.id.as_str());
            let (fact, gone) = match (current.get(&u.fact.id), replaced) {
                (Some(f), _) => (Arc::clone(f), Gone::No),
                (None, Some(replaced)) => match replaced.get(&u.fact.id) {
                    Some(into) => (
                        Arc::new(u.fact.clone()),
                        Gone::Replaced(into.as_str().into()),
                    ),
                    None => (Arc::new(u.fact.clone()), Gone::Forgotten),
                },
                // before the store answers, the log's version shows
                (None, None) if u.fact.forgotten => (Arc::new(u.fact.clone()), Gone::Forgotten),
                (None, None) => (Arc::new(u.fact.clone()), Gone::No),
            };
            let action = u.written.map(|_| u.action.as_str());
            let link = match action {
                Some("update") => Some("Updated in this session"),
                Some("forget") => Some("Forgotten in this session"),
                Some(_) => Some("Added in this session"),
                None => u.recalled.map(|_| "Recalled in this session"),
            };
            let state = match &gone {
                Gone::No => None,
                Gone::Replaced(_) => Some("Replaced by consolidation"),
                // the link already says it when the session forgot it
                Gone::Forgotten if action == Some("forget") => None,
                Gone::Forgotten => Some("Forgotten since"),
            };
            let mut recover = match &gone {
                Gone::Replaced(into) => self
                    .tidy(into)
                    .map_or(Recover::None, |(_, recover)| recover),
                Gone::Forgotten if self.listing.is_some() => Recover::Restore,
                _ => Recover::None,
            };
            let mut words: Vec<&str> = link.into_iter().chain(state).collect();
            let reason;
            if gone == Gone::No
                && let Some((tidy, undo)) = self.tidy(&fact.id)
            {
                reason = format!("Tidied: {}", tidy.reason);
                words.push(&reason);
                recover = undo;
            }
            let (shown, spans) = inline(&fact);
            rows.push(MemoryRow {
                note: words.join(" \u{b7} ").into(),
                link: link.unwrap_or_default(),
                fact,
                words: shown,
                spans,
                gone,
                recover,
            });
        }
        if let Some(listing) = &self.listing {
            for id in &listing.order {
                let Some(f) = listing.current.get(id) else {
                    continue;
                };
                if f.level == LEVEL_SESSION && f.scope == session && !met.contains(id.as_str()) {
                    rows.push(self.kept_row(f, Some(session)));
                }
            }
        }
        rows
    }

    /// The rows of a machine or a project: every kept fact, in order.
    fn scope_rows(&self) -> Vec<MemoryRow> {
        let Some(listing) = &self.listing else {
            return Vec::new();
        };
        listing
            .order
            .iter()
            .filter_map(|id| listing.current.get(id))
            .map(|f| self.kept_row(f, None))
            .collect()
    }

    /// A fact the store keeps: who wrote it, and consolidation's change.
    fn kept_row(&self, f: &Arc<Fact>, session: Option<&str>) -> MemoryRow {
        let s = &f.source;
        let mut words = Vec::new();
        if !s.session.is_empty() && session != Some(s.session.as_str()) {
            let short: String = s.session.chars().take(8).collect();
            words.push(format!("From session {short}"));
        } else if !s.routine.is_empty() {
            words.push("By consolidation".to_owned());
        } else if !s.client.is_empty() {
            words.push("By a person".to_owned());
        }
        let mut recover = Recover::None;
        if let Some((tidy, undo)) = self.tidy(&f.id) {
            words.push(format!("Tidied: {}", tidy.reason));
            recover = undo;
        }
        let (shown, spans) = inline(f);
        MemoryRow {
            fact: Arc::clone(f),
            words: shown,
            spans,
            gone: Gone::No,
            note: words.join(" \u{b7} ").into(),
            link: "",
            recover,
        }
    }
}

/// What a fact's row shows of its text: its inline Markdown read by the
/// feed's parser, built with the rows, so the window shapes it as it is.
fn inline(fact: &Fact) -> (Arc<str>, Arc<[crate::row::Span]>) {
    crate::row::inline_paragraph(&fact.text)
        .unwrap_or_else(|| (fact.text.as_str().into(), Arc::from(Vec::new())))
}

/// The store's facts of the scope and the open proposals; a failure of
/// the proposals keeps the last ones.
type Listed = (Result<MemoryList, RequestError>, Option<Vec<Proposal>>);

async fn list(source: Arc<MemoryConnection>, scope: MemoryScope) -> Listed {
    let request = match &scope {
        MemoryScope::Session(key) => MemoryRequest::Session(key.id.to_string()),
        MemoryScope::Machine(_) => MemoryRequest::Scope {
            level: LEVEL_MACHINE.into(),
            scope: String::new(),
        },
        MemoryScope::Project { key, .. } => MemoryRequest::Scope {
            level: LEVEL_PROJECT.into(),
            scope: key.to_string(),
        },
    };
    let facts = match source.request(request).await {
        Ok(MemoryAnswer::List(list)) => Ok(Arc::unwrap_or_clone(list)),
        Ok(_) => Err(RequestError::new("the store answered something else")),
        Err(error) => Err(error),
    };
    if facts.is_err() {
        return (facts, None);
    }
    let proposals = match source.request(MemoryRequest::Proposals).await {
        Ok(MemoryAnswer::Proposals(list)) => Some(list.to_vec()),
        _ => None,
    };
    (facts, proposals)
}

type Pending = Pin<Box<dyn Future<Output = Listed> + Send>>;

/// What the task holds between its wakes.
struct Task {
    scope: MemoryScope,
    slot: Slot<MemorySnap>,
    builder: Builder,
    admission: Arc<Mutex<Admission>>,
    cancel: CancellationToken,
    /// The follow of the store, from the first listing on.
    follow: Option<CancellationToken>,
    events: mpsc::UnboundedSender<MemoryEvent>,
    /// When the next listing is to be asked.
    due: Option<tokio::time::Instant>,
    /// The follow lost its connection: what changed meanwhile is listed
    /// once it is ready again.
    reconnecting: bool,
    /// How long after a failed listing the next is tried: it doubles
    /// from half a second to half a minute and starts over after a
    /// listing that succeeds.
    retry: Duration,
}

impl Task {
    fn finish(&mut self, nudges: &mut mpsc::UnboundedReceiver<Nudge>) {
        {
            let mut admission = self
                .admission
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            admission.stopped = true;
        }
        if let Some(follow) = self.follow.take() {
            follow.cancel();
        }
        // close first: later completions invoke their callback in their own task
        nudges.close();
        while let Ok(nudge) = nudges.try_recv() {
            if let Nudge::Applied(answer, done) = nudge {
                done.finish(answer);
            }
        }
    }

    /// Publishes acquisition of the endpoint shared by this watch's
    /// reads and writes. Failure is definite: no request was dispatched.
    fn bound(
        &mut self,
        answer: Result<Arc<MemoryConnection>, RequestError>,
        binding: &Slot<Binding>,
    ) -> bool {
        let ready = match answer {
            Ok(connection) => {
                let accepted = {
                    let mut admission = self
                        .admission
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    if admission.stopped {
                        false
                    } else {
                        admission.connection = Some(Arc::clone(&connection));
                        true
                    }
                };
                if !accepted {
                    return false;
                }
                binding.publish(Arc::new(Binding::Ready(Arc::clone(&connection))));
                self.builder.connection = Some(connection);
                self.builder.error = None;
                self.due = Some(tokio::time::Instant::now());
                true
            }
            Err(error) => {
                binding.publish(Arc::new(Binding::Failed(error.clone())));
                self.builder.error = Some(format!("Could not load memory: {error}").into());
                false
            }
        };
        self.publish();
        ready
    }

    fn publish(&mut self) {
        self.slot.publish(Arc::new(self.builder.snapshot()));
    }

    /// Lists again once changes settle; a listing already due stays due.
    fn settle(&mut self) {
        if self.due.is_none() {
            self.due = Some(tokio::time::Instant::now() + SETTLE);
        }
    }

    fn uses(&mut self, uses: Arc<[MemoryUse]>) {
        self.builder.uses = uses;
        if self.builder.uses_stale() {
            self.settle();
        }
        self.publish();
    }

    fn nudged(&mut self, nudge: Nudge) {
        match nudge {
            Nudge::Refresh => self.settle(),
            Nudge::Applied(answer, done) => {
                match &answer {
                    Ok(fact) => {
                        if let Some(fact) = fact {
                            self.builder.apply(fact);
                            self.publish();
                        }
                        self.settle();
                    }
                    Err(error) if error.is_uncertain() => self.settle(),
                    Err(_) => {}
                }
                done.finish(answer);
            }
        }
    }

    fn event(&mut self, event: MemoryEvent) {
        match event {
            MemoryEvent::Version(version) => {
                if self.builder.concerns_version(&version) {
                    self.settle();
                }
            }
            MemoryEvent::Ready => {
                if std::mem::take(&mut self.reconnecting) {
                    self.settle();
                }
            }
            MemoryEvent::Lost(_) => self.reconnecting = true,
            MemoryEvent::Failed(why) => {
                self.builder.watch_error = Some(format!(
                    "Live memory updates stopped: {why}. This list may be out of date. Reopen memory to retry."
                ).into());
                self.publish();
            }
        }
    }

    fn listed(&mut self, (facts, proposals): Listed) {
        match facts {
            Ok(answer) => {
                self.retry = crate::hub::WATCH_BACKOFF.0;
                let seq = answer.seq;
                self.builder.take(answer);
                if self.follow.is_none() {
                    let token = self.cancel.child_token();
                    let events = self.events.clone();
                    tokio::spawn(crate::hub::follow_bound_memory(
                        Arc::clone(
                            self.builder
                                .connection
                                .as_ref()
                                .expect("listed on a binding"),
                        ),
                        seq,
                        Box::new(move |event| {
                            let _ = events.send(event);
                        }),
                        token.clone(),
                    ));
                    self.follow = Some(token);
                }
            }
            Err(error) => {
                // the error shows while the listing is tried again: a
                // panel opened during an outage lists once it is over,
                // and the follow starts with that first listing
                self.builder.error = Some(format!("Could not load memory: {error}").into());
                let at = tokio::time::Instant::now() + self.retry;
                self.due = Some(self.due.map_or(at, |due| due.min(at)));
                self.retry = (self.retry * 2).min(crate::hub::WATCH_BACKOFF.1);
            }
        }
        if let Some(proposals) = proposals {
            self.builder.proposals = proposals;
        }
        self.publish();
    }
}

/// The task: lists, follows the store, builds and publishes.
async fn run(
    source: Arc<dyn Source>,
    scope: MemoryScope,
    slot: Slot<MemorySnap>,
    mut uses: watch::Receiver<Arc<[MemoryUse]>>,
    mut nudges: mpsc::UnboundedReceiver<Nudge>,
    cancel: CancellationToken,
    (binding, initial, admission): (
        Slot<Binding>,
        Option<Arc<MemoryConnection>>,
        Arc<Mutex<Admission>>,
    ),
) {
    let (events, mut followed) = mpsc::unbounded_channel::<MemoryEvent>();
    let mut task = Task {
        builder: Builder::new(scope.clone()),
        scope,
        slot,
        admission,
        cancel,
        follow: None,
        events,
        // the first listing is asked at once; later ones once changes
        // settle
        due: Some(tokio::time::Instant::now()),
        reconnecting: false,
        retry: crate::hub::WATCH_BACKOFF.0,
    };
    let mut pending: Option<Pending> = None;
    let mut connecting = Some(initial.map_or_else(
        || Arc::clone(&source).bind_memory(Arc::clone(task.scope.machine())),
        |connection| Box::pin(async { Ok(connection) }) as crate::BoxFuture<'static, _>,
    ));
    let mut bind_at = None;
    let mut bind_delay = crate::hub::WATCH_BACKOFF.0;
    loop {
        if connecting.is_none()
            && task.builder.connection.is_none()
            && bind_at.is_some_and(|at| at <= tokio::time::Instant::now())
        {
            binding.publish(Arc::new(Binding::Connecting));
            connecting = Some(Arc::clone(&source).bind_memory(Arc::clone(task.scope.machine())));
            bind_at = None;
        }
        if pending.is_none()
            && task.builder.connection.is_some()
            && let Some(at) = task.due
            && at <= tokio::time::Instant::now()
        {
            task.due = None;
            pending = Some(Box::pin(list(
                Arc::clone(task.builder.connection.as_ref().expect("bound")),
                task.scope.clone(),
            )));
        }
        // a listing that is out is waited for before the next is due
        let wake_at = if task.builder.connection.is_some() {
            task.due.filter(|_| pending.is_none())
        } else {
            bind_at
        };
        tokio::select! {
            // a panel that left does no more work
            biased;
            () = task.cancel.cancelled() => break,
            changed = uses.changed() => {
                if changed.is_err() {
                    break;
                }
                let next = Arc::clone(&uses.borrow_and_update());
                task.uses(next);
            }
            connected = async {
                match connecting.as_mut() {
                    Some(future) => future.await,
                    None => std::future::pending().await,
                }
            } => {
                connecting = None;
                if !task.bound(connected, &binding) {
                    bind_at = Some(tokio::time::Instant::now() + bind_delay);
                    bind_delay = (bind_delay * 2).min(crate::hub::WATCH_BACKOFF.1);
                }
            }
            nudge = nudges.recv() => match nudge {
                Some(nudge) => task.nudged(nudge),
                None => break,
            },
            Some(event) = followed.recv() => task.event(event),
            listed = async {
                match pending.as_mut() {
                    Some(pending) => pending.await,
                    None => std::future::pending().await,
                }
            } => {
                pending = None;
                task.listed(listed);
            }
            () = async {
                match wake_at {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => {}
        }
    }
    task.finish(&mut nudges);
}

#[cfg(test)]
#[path = "memory_binding_tests.rs"]
mod binding_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn fact(id: &str, level: &str, scope: &str, text: &str) -> Fact {
        Fact {
            id: id.into(),
            level: level.into(),
            scope: scope.into(),
            text: text.into(),
            ..Fact::default()
        }
    }

    fn session() -> MemoryScope {
        MemoryScope::Session(SessionKey::new("m", "s1"))
    }

    fn listing(facts: Vec<Fact>) -> MemoryList {
        MemoryList {
            facts,
            project: "p".into(),
            machine: "m".into(),
            ..MemoryList::default()
        }
    }

    #[test]
    fn a_session_shows_what_it_met_then_its_own_facts() {
        let mut b = Builder::new(session());
        let met = fact("a", LEVEL_MACHINE, "", "uses go");
        b.uses = vec![MemoryUse {
            fact: met.clone(),
            recalled: Some((1, 0)),
            written: None,
            action: String::new(),
        }]
        .into();
        // before the store answers, the log's version shows, with no way
        // back offered
        let rows = b.snapshot().rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(&*rows[0].note, "Recalled in this session");
        let mut forgotten = fact("x", LEVEL_SESSION, "s1", "gone");
        forgotten.forgotten = true;
        b.take(listing(vec![
            fact("own", LEVEL_SESSION, "s1", "mine"),
            fact("other", LEVEL_SESSION, "s2", "theirs"),
            forgotten,
        ]));
        let rows = b.snapshot().rows;
        let texts: Vec<_> = rows.iter().map(|r| r.fact.text.as_str()).collect();
        assert_eq!(texts, ["uses go", "mine"]);
        assert_eq!(rows[0].gone, Gone::Forgotten, "the store does not keep it");
        assert_eq!(
            &*rows[0].note,
            "Recalled in this session \u{b7} Forgotten since"
        );
        assert_eq!(rows[0].recover, Recover::Restore);
    }

    #[test]
    fn a_merged_fact_offers_undo_of_the_merge_that_replaced_it() {
        let mut b = Builder::new(session());
        b.uses = vec![MemoryUse {
            fact: fact("old", LEVEL_PROJECT, "p", "old words"),
            recalled: Some((1, 0)),
            written: None,
            action: String::new(),
        }]
        .into();
        let mut list = listing(vec![fact("new", LEVEL_PROJECT, "p", "new words")]);
        list.replaced.insert("old".into(), "new".into());
        list.tidied.insert(
            "new".into(),
            Tidy {
                reason: "same fact".into(),
                merged: vec!["old".into()],
            },
        );
        b.take(list);
        let rows = b.snapshot().rows;
        assert_eq!(rows[0].gone, Gone::Replaced("new".into()));
        assert_eq!(
            rows[0].recover,
            Recover::UndoMerge {
                fact: "new".into(),
                merged: vec!["old".to_owned()].into()
            }
        );
    }

    #[test]
    fn an_answered_fact_takes_its_place_or_leaves() {
        let mut b = Builder::new(MemoryScope::Machine("m".into()));
        let mut pinned = fact("p", LEVEL_MACHINE, "", "pinned");
        pinned.pinned = true;
        b.take(listing(vec![pinned, fact("a", LEVEL_MACHINE, "", "a")]));
        b.apply(&Arc::new(fact("n", LEVEL_MACHINE, "", "new")));
        let texts = |b: &mut Builder| {
            b.snapshot()
                .rows
                .iter()
                .map(|r| r.fact.text.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(texts(&mut b), ["pinned", "new", "a"], "after the pinned");
        let mut gone = fact("a", LEVEL_MACHINE, "", "a");
        gone.forgotten = true;
        b.apply(&Arc::new(gone));
        b.apply(&Arc::new(fact("n", LEVEL_PROJECT, "p", "new")));
        assert_eq!(texts(&mut b), ["pinned"], "forgotten, and moved away");
    }

    #[test]
    fn a_suggestion_says_what_it_would_do() {
        let mut b = Builder::new(session());
        b.take(listing(Vec::new()));
        b.proposals = vec![
            Proposal {
                id: "p1".into(),
                kind: "promote".into(),
                session: "s1".into(),
                level: "project".into(),
                ..Proposal::default()
            },
            Proposal {
                id: "p2".into(),
                kind: "forget".into(),
                session: "s1".into(),
                ..Proposal::default()
            },
            Proposal {
                id: "p3".into(),
                kind: "forget".into(),
                session: "s9".into(),
                ..Proposal::default()
            },
        ];
        let titles: Vec<_> = b
            .snapshot()
            .suggestions
            .iter()
            .map(|s| s.title.to_string())
            .collect();
        assert_eq!(titles, ["Suggested: Move to project", "Suggested: Forget"]);
    }

    /// A store whose listings fail while `down` holds, and count.
    struct Flaky {
        down: Arc<std::sync::atomic::AtomicUsize>,
        lists: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl Source for Flaky {
        fn follow(
            &self,
            _session: SessionKey,
            _after: u64,
            cancel: CancellationToken,
            _out: mpsc::Sender<crate::source::Batch>,
        ) -> crate::source::BoxFuture<'static, ()> {
            Box::pin(async move { cancel.cancelled().await })
        }

        fn watch(
            &self,
            cancel: CancellationToken,
            _out: mpsc::Sender<crate::directory::DirectoryUpdate>,
        ) -> crate::source::BoxFuture<'static, ()> {
            Box::pin(async move { cancel.cancelled().await })
        }

        fn memory(
            &self,
            _machine: Arc<str>,
            request: MemoryRequest,
        ) -> crate::source::BoxFuture<'static, Result<MemoryAnswer, RequestError>> {
            use std::sync::atomic::Ordering;
            let (down, lists) = (Arc::clone(&self.down), Arc::clone(&self.lists));
            Box::pin(async move {
                match request {
                    MemoryRequest::Scope { .. } => {
                        lists.fetch_add(1, Ordering::SeqCst);
                        let failing = down
                            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                            .is_ok();
                        if failing {
                            return Err(RequestError::new("connection refused"));
                        }
                        Ok(MemoryAnswer::List(Arc::new(listing(vec![fact(
                            "a",
                            LEVEL_MACHINE,
                            "",
                            "uses go",
                        )]))))
                    }
                    MemoryRequest::Proposals => Ok(MemoryAnswer::Proposals(Arc::from(Vec::new()))),
                    _ => Err(RequestError::new("not here")),
                }
            })
        }
    }

    /// What a test holds of a task: its slot, the sender of its nudges,
    /// its cancellation, and the sender of its uses.
    type Held = (
        Slot<MemorySnap>,
        mpsc::UnboundedSender<Nudge>,
        CancellationToken,
        watch::Sender<Arc<[MemoryUse]>>,
    );

    /// The task of a machine's panel over `source`, and what holds it.
    fn task(source: Flaky) -> (impl Future<Output = ()>, Held) {
        let slot = Slot::new(Arc::new(MemorySnap::default()), &Wakes::new(|| {}));
        let (uses, uses_rx) = watch::channel::<Arc<[MemoryUse]>>(Arc::from(Vec::new()));
        let (nudges, inbox) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let run = run(
            Arc::new(source),
            MemoryScope::Machine("m".into()),
            slot.clone(),
            uses_rx,
            inbox,
            cancel.clone(),
            (
                Slot::new(Arc::new(Binding::Connecting), &Wakes::new(|| {})),
                None,
                Arc::new(Mutex::new(Admission::default())),
            ),
        );
        (run, (slot, nudges, cancel, uses))
    }

    #[tokio::test(start_paused = true)]
    async fn a_first_listing_that_fails_is_tried_again_and_the_error_shows_meanwhile() {
        use std::sync::atomic::Ordering;
        let down = Arc::new(std::sync::atomic::AtomicUsize::new(2));
        let lists = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (run, (slot, _nudges, cancel, _uses)) = task(Flaky {
            down: Arc::clone(&down),
            lists: Arc::clone(&lists),
        });
        let task = tokio::spawn(run);
        let started = tokio::time::Instant::now();
        // the outage: the error shows, with nothing listed
        let mut seen = slot.generation();
        let failed = loop {
            slot.changed(seen).await;
            let (snap, generation) = slot.load_with_generation();
            seen = generation;
            if snap.error.is_some() {
                break snap;
            }
        };
        assert!(!failed.listed);
        assert!(
            failed
                .error
                .as_deref()
                .is_some_and(|e| e.contains("connection refused"))
        );
        // the recovery: listed again by itself, on a backoff, error gone
        let recovered = tokio::time::timeout(Duration::from_secs(120), async {
            loop {
                slot.changed(seen).await;
                let (snap, generation) = slot.load_with_generation();
                seen = generation;
                if snap.listed {
                    break snap;
                }
                assert!(snap.error.is_some(), "the error stays while it retries");
            }
        })
        .await
        .expect("the panel lists again after the outage");
        assert_eq!(recovered.rows.len(), 1);
        assert!(recovered.error.is_none());
        assert_eq!(
            lists.load(Ordering::SeqCst),
            3,
            "two failures, then the listing"
        );
        // half a second, then a second: bounded, not a busy loop
        assert!(started.elapsed() >= Duration::from_millis(1500));
        // a panel that leaves during an outage tries no more
        down.store(usize::MAX, Ordering::SeqCst);
        cancel.cancel();
        task.await.expect("the task ends");
        let after = lists.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(120)).await;
        assert_eq!(
            lists.load(Ordering::SeqCst),
            after,
            "no retry after the panel left"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_change_whose_end_is_queued_when_the_panel_leaves_still_ends() {
        let (run, (_slot, nudges, cancel, _uses)) = task(Flaky {
            down: Arc::default(),
            lists: Arc::default(),
        });
        // the gate: the end is queued and the panel left before the task
        // looks at either, so the task sees both at once
        let (tx, rx) = std::sync::mpsc::channel();
        let queued = nudges.send(Nudge::Applied(
            Ok(None),
            Done::new(move |answer| {
                let _ = tx.send(answer);
            }),
        ));
        assert!(queued.is_ok());
        cancel.cancel();
        run.await;
        let ends: Vec<MemoryDone> = rx.try_iter().collect();
        assert_eq!(ends, [Ok(None)], "the change's own end, once");
        // a change that ends after the task left ends on the sender's side
        assert!(nudges.send(Nudge::Refresh).is_err(), "the inbox is closed");
    }

    #[test]
    fn an_end_dropped_unread_is_told_as_uncertain() {
        let (tx, rx) = std::sync::mpsc::channel();
        let done = Done::new(move |answer| {
            let _ = tx.send(answer);
        });
        drop(done);
        let ends: Vec<MemoryDone> = rx.try_iter().collect();
        assert!(
            matches!(ends.as_slice(), [Err(e)] if e.is_uncertain()),
            "{ends:?}"
        );
    }
}
