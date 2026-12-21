//! The runtime and the UI's handle to it.
//!
//! Contract: a [`Hub`] owns a small multi-thread runtime, the directory
//! task, and one follow (two tasks) per open session. The UI calls
//! `open` and `close` from its thread: they take a short lock that no
//! runtime task takes and spawn or cancel without waiting, so they never
//! block on the runtime. Every task runs under one tracker, so `close`
//! cancels a follow's tasks promptly and `shutdown` joins all of them.
//!
//! `request` queues a command to the runtime and returns its id at once;
//! see `request`. A follow's source runs under a supervisor that keeps it going while the
//! session does not exist yet (see `supervise`). `shutdown` waits up to
//! `Config::shutdown_grace` for the tasks to end, then drops them, so a
//! source that ignores cancellation cannot hang it.
//!
//! Limits: a session that is open keeps its follow; closed follows stay
//! for `retain_closed` closes (LRU) so a tab reopened soon shows at once.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::sync::mpsc::{self, Receiver, Sender, UnboundedReceiver, UnboundedSender};
use tokio::sync::{Notify, oneshot};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::directory::{
    Directory, DirectorySnap, DirectoryUpdate, FILTERED_EVERY, Filter, SessionKey,
};
use crate::file::{FileReadError, SaveError};
use crate::machine::MachineWatch;
use crate::pace::Pace;
use crate::providers::{ProviderError, ProviderRequest, Providers};
use crate::query::ShellTranscript;
use crate::request::{
    self, Command, ForkRequest, Forked, Image, MemoryAnswer, MemoryEvent, MemoryRequest, Note,
    Queued, Refreshed, RequestError, RequestId, Requests, SubmitMode, UploadError,
};
use crate::row::{Row, RowId};
use crate::session::{self, Folder, Local, SessionSnap};
use crate::slot::{Slot, Wakes};
use crate::source::{BoxFuture, DocumentImageRequest, Source};
use crate::summary::CallAt;
use crate::supervise::{CHANNEL, supervise};
use crate::terminal::TerminalSource;
use crate::timeline::control::{Activation, Control as TimelineControl};
use ev_client::Models;
use ev_client::{FactChange, FactDraft, MemoryList, Proposal};
use ev_protocol::{Attachment, DirectoryListing, DirectoryStatus, Fact, FileContent, Version};

/// Snapshots the UI keeps for diffing hold the last reference to a
/// snapshot once the slot moves on. Freeing one costs the thread that
/// drops it, so the UI hands it back with [`Hub::retire`].
///
/// The most snapshots in the queue that waits for the runtime. The
/// application's heaviest workloads (`desk.firehose`, `desk.open_300k`)
/// peak at 5 waiting, so 256 is about 50 times the real peak. The list
/// is allocated once, at this size: `retire` never allocates, never
/// waits and never frees while the list has room. Only when 256 wait,
/// which takes a runtime that freed nothing for dozens of frames, is the
/// next one freed by the caller, and the probe counts it.
///
/// This bounds the queued batch, not everything alive: the drainer
/// swaps the batch out and frees it while the queue refills, so up to
/// two batches (512 handles) can exist at once. The probe's counters
/// count released `Arc` handles, not destroyed snapshots: a snapshot
/// that shares its rows with a live one is not destroyed when its handle
/// goes. The bound says nothing about bytes; what a handle keeps alive
/// depends on how much it shares with the live snapshot.
pub const RETIRE_BACKLOG: usize = 256;

/// What a machine's server answered, and when.
type KeptModels = (Instant, Arc<Models>);

/// How long [`Hub::models`] keeps what a machine's server answered.
pub const MODELS_TTL: Duration = Duration::from_secs(30);

/// How many file requests ([`Hub::list_dir`], [`Hub::file_status`]) run
/// at once.
pub const FILE_REQUESTS: usize = 8;
const INTERACTIVE_FILE_RESERVE: usize = 2;
const BACKGROUND_FILE_REQUESTS: usize = FILE_REQUESTS - INTERACTIVE_FILE_RESERVE;

/// How many file requests wait for one of those to end before the next
/// is refused.
pub const FILE_WAITING: usize = 256;

/// Concurrent forks, including their attachment uploads and first inputs.
const FORKS: usize = 4;
const VOLUME_STARTS: usize = 4;

/// A watch of a memory store: dropping it, or [`MemoryWatch::stop`], ends
/// the watch.
#[must_use = "dropping a watch ends it"]
pub struct MemoryWatch {
    cancel: CancellationToken,
}

impl MemoryWatch {
    /// Ends the watch: no event is sent after this returns, except one
    /// already being sent.
    pub fn stop(&self) {
        self.cancel.cancel();
    }
}

impl Drop for MemoryWatch {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// A follow of a machine's notifications: dropping it, or
/// [`NotificationsWatch::stop`], ends the follow and takes the
/// machine's notifications out of [`Hub::notifications`].
#[must_use = "dropping a watch ends it"]
pub struct NotificationsWatch {
    cancel: CancellationToken,
    machine: Arc<str>,
    inner: std::sync::Weak<Inner>,
}

impl NotificationsWatch {
    /// Ends the follow, as dropping does.
    pub fn stop(&self) {
        self.cancel.cancel();
        if let Some(inner) = self.inner.upgrade()
            && let Some(messages) = inner.notice_messages.get()
        {
            let _ = messages.send(crate::notifications::Msg::Gone(Arc::clone(&self.machine)));
        }
    }
}

impl Drop for NotificationsWatch {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What each machine's server last answered with for the catalog of
/// projects, and the machines asked and not yet answered.
#[derive(Default)]
struct Catalogs {
    answered: Vec<(Arc<str>, Vec<ev_protocol::WorkProject>)>,
    asking: Vec<Arc<str>>,
    /// The machines whose last ask failed, with why.
    failed: Vec<(Arc<str>, Arc<str>)>,
}

/// A reader of a session's call index
/// ([`SessionSummary::calls_of`](crate::summary::SessionSummary::calls_of)):
/// while one lives, the session's follow keeps the index; dropping it
/// leaves. Several may watch one session; the last to leave drops the
/// index.
#[must_use = "dropping a watch leaves it"]
pub struct CallsWatch {
    inner: std::sync::Weak<Inner>,
    session: SessionKey,
    incarnation: u64,
}

impl Drop for CallsWatch {
    fn drop(&mut self) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let mut follows = inner.follows.lock();
        if let Some(entry) = follows
            .by_key
            .get_mut(&self.session)
            .filter(|entry| entry.incarnation == self.incarnation)
        {
            entry.watchers = entry.watchers.saturating_sub(1);
            if entry.watchers == 0 {
                let _ = entry.locals.send(Local::WatchCalls(false));
            }
        }
    }
}

/// How long a memory watch waits before it connects again, at first and
/// at most.
pub(crate) const WATCH_BACKOFF: (Duration, Duration) =
    (Duration::from_millis(500), Duration::from_secs(30));

/// How many images upload at once ([`Hub::upload`]).
pub const UPLOADS: usize = 4;

const DOCUMENT_IMAGE_LIMIT: usize = 8;

/// A snapshot the UI is done with.
pub enum Retired {
    Session(Arc<SessionSnap>),
    Directory(Arc<DirectorySnap>),
    Archives(Arc<crate::archives::ArchiveSnap>),
    /// A replaced or rejected preview document and the ids it was
    /// compared with; either may own the last reference to its history.
    Document(Arc<crate::row::document::Document>, Arc<[u64]>),
    File(Arc<FileContent>),
    FileSlot(Slot<crate::FileWatchState>),
    Timeline(Arc<crate::timeline::TimelineSnap>),
    TimelineSlot(Slot<crate::timeline::TimelineSnap>),
    TimelineGraph(Arc<crate::timeline::graph::GraphSnapshot>),
    TimelineGraphSlot(Slot<crate::timeline::graph::GraphSnapshot>),
}

impl From<Arc<crate::timeline::TimelineSnap>> for Retired {
    fn from(snap: Arc<crate::timeline::TimelineSnap>) -> Self {
        Self::Timeline(snap)
    }
}

impl From<Arc<SessionSnap>> for Retired {
    fn from(snap: Arc<SessionSnap>) -> Self {
        Self::Session(snap)
    }
}

impl From<Arc<crate::archives::ArchiveSnap>> for Retired {
    fn from(snap: Arc<crate::archives::ArchiveSnap>) -> Self {
        Self::Archives(snap)
    }
}

impl From<Arc<DirectorySnap>> for Retired {
    fn from(snap: Arc<DirectorySnap>) -> Self {
        Self::Directory(snap)
    }
}

impl From<(Arc<crate::row::document::Document>, Arc<[u64]>)> for Retired {
    fn from((document, base): (Arc<crate::row::document::Document>, Arc<[u64]>)) -> Self {
        Self::Document(document, base)
    }
}

/// Retired snapshots waiting for the runtime to free them: a list of
/// [`RETIRE_BACKLOG`] slots, allocated once, and a wake, so retiring
/// allocates nothing.
struct Garbage {
    items: Mutex<Vec<Retired>>,
    wake: Notify,
    #[cfg(feature = "probe")]
    stats: RetireProbe,
}

/// What retiring did, for tests and the perf case of the overload.
#[cfg(feature = "probe")]
struct RetireProbe {
    after_take: Mutex<Option<Arc<RetireBatchGate>>>,
    progress: Notify,
    caller_frees: std::sync::atomic::AtomicU64,
    runtime_frees: std::sync::atomic::AtomicU64,
    peak: std::sync::atomic::AtomicUsize,
    /// The drainer takes a permit for each pass; a test holds it to stand
    /// for a runtime that is busy elsewhere.
    gate: Arc<tokio::sync::Semaphore>,
}

#[cfg(feature = "probe")]
impl Default for RetireProbe {
    fn default() -> Self {
        Self {
            after_take: Mutex::new(None),
            progress: Notify::new(),
            caller_frees: std::sync::atomic::AtomicU64::new(0),
            runtime_frees: std::sync::atomic::AtomicU64::new(0),
            peak: std::sync::atomic::AtomicUsize::new(0),
            gate: Arc::new(tokio::sync::Semaphore::new(1)),
        }
    }
}

/// Where retired snapshots were freed, and how many waited at most.
#[cfg(feature = "probe")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetireStats {
    /// Snapshots `retire` freed on its caller's thread.
    pub caller_frees: u64,
    /// Snapshots the runtime freed.
    pub runtime_frees: u64,
    /// The most snapshots that waited for the runtime at once.
    pub peak_backlog: usize,
}

/// Holds an actual draining batch after swap, without holding the queue lock.
#[cfg(feature = "probe")]
pub struct RetireBatchGate {
    entered: std::sync::atomic::AtomicBool,
    reached: Notify,
    proceed: tokio::sync::Semaphore,
}

#[cfg(feature = "probe")]
impl RetireBatchGate {
    pub async fn entered(&self) {
        loop {
            let mut wait = std::pin::pin!(self.reached.notified());
            wait.as_mut().enable();
            if self.entered.load(Ordering::Acquire) {
                return;
            }
            wait.await;
        }
    }
    pub fn release(&self) {
        self.proceed.add_permits(1);
    }
}

/// How a hub runs.
#[derive(Clone, Debug)]
pub struct Config {
    /// Runtime worker threads.
    pub workers: usize,
    /// The least time between publishes of one slot while events arrive.
    pub publish_interval: Duration,
    /// Closed follows kept alive, newest first.
    pub retain_closed: usize,
    /// How long `shutdown` waits for tasks to end before it drops them.
    pub shutdown_grace: Duration,
    /// The id this client sends as `X-Ev-Client`; a snapshot says whether
    /// it controls the session by comparing the controller with it.
    pub client: Arc<str>,
}

impl Default for Config {
    fn default() -> Self {
        let cores = std::thread::available_parallelism().map_or(2, usize::from);
        Self {
            workers: (cores / 3).clamp(2, 4),
            publish_interval: Duration::from_millis(8),
            retain_closed: 4,
            shutdown_grace: Duration::from_secs(2),
            client: "".into(),
        }
    }
}

struct Entry {
    slot: Slot<SessionSnap>,
    cancel: CancellationToken,
    /// The queue of the session's commands, made with the first.
    queue: Option<Sender<Queued>>,
    /// Writes for a started session must not go to a replacement machine.
    start_route: Option<crate::DirectoryRoute>,
    /// What the hub tells the follow of this client's commands.
    locals: UnboundedSender<Local>,
    voice_captions: CancellationToken,
    /// How many opens are not yet closed.
    opened: u32,
    /// How many [`CallsWatch`]es are alive; the call index is kept while
    /// there is one.
    watchers: u32,
    /// How many changes watches watch the session's edits; they are kept
    /// while there is one.
    edit_watchers: u32,
    /// How many timeline watches watch the session's spans; they are kept
    /// while there is one.
    timeline_watchers: u32,
    timeline_revision: u64,
    timeline_controls: UnboundedSender<TimelineControl>,
    /// Tells this follow from a later one of the same session, so a guard
    /// of a follow that ended does not unwatch the next.
    incarnation: u64,
}

/// One call's caption feed. A recovery binding never follows a new route or follow.
pub struct VoiceCaptions {
    slot: Slot<SessionSnap>,
    locals: UnboundedSender<Local>,
    owner: crate::DirectoryRoute,
    valid: CancellationToken,
}

impl VoiceCaptions {
    pub fn ready_epoch(&self) -> Option<u64> {
        let snap = self.slot.load();
        (!self.valid.is_cancelled() && snap.voice_origin() == Some(&self.owner))
            .then_some(snap.reset_epoch)
    }

    /// Capture a replay binding before requesting the room snapshot, not on reply.
    pub fn binding(&self, epoch: u64) -> Option<CaptionBinding<'_>> {
        (self.ready_epoch() == Some(epoch)).then(|| CaptionBinding {
            feed: self,
            epoch,
            inbox: Arc::new(crate::session::captions::Inbox::default()),
        })
    }
}

pub struct CaptionBinding<'a> {
    feed: &'a VoiceCaptions,
    pub epoch: u64,
    inbox: Arc<crate::session::captions::Inbox>,
}

impl CaptionBinding<'_> {
    pub fn publish(&self, room: &str, generation: u64, lines: &[ev_client::VoiceLine]) {
        if self.feed.ready_epoch() == Some(self.epoch) && self.inbox.offer(room, generation, lines)
        {
            let _ = self.feed.locals.send(Local::Captions {
                epoch: self.epoch,
                inbox: self.inbox.clone(),
                owner: Some(self.feed.owner.clone()),
                valid: self.feed.valid.clone(),
            });
        }
    }
}

#[derive(Default)]
struct Follows {
    by_key: FxHashMap<SessionKey, Entry>,
    /// Closed follows, the oldest close first.
    closed: VecDeque<SessionKey>,
}

struct Inner {
    handle: Handle,
    source: Arc<dyn Source>,
    wakes: Wakes,
    config: Config,
    directory: Slot<DirectorySnap>,
    /// What the UI asks of the directory task.
    directory_control: UnboundedSender<DirectoryControl>,
    requests: Slot<Requests>,
    /// The unread notifications of the machines being followed.
    notifications: Slot<crate::notifications::Notifications>,
    /// The project catalogs the machines answered, and the merged snapshot.
    projects: Slot<crate::projects::Projects>,
    catalogs: Mutex<Catalogs>,
    /// The archived sessions, while the library is open.
    archives: Slot<crate::archives::ArchiveSnap>,
    archive_control: tokio::sync::watch::Sender<crate::archives::Control>,
    /// Set when the first opening of the library starts its task.
    archive_task: std::sync::Once,
    /// How many archive lists the task collected.
    #[cfg(feature = "probe")]
    archive_lists: Arc<std::sync::atomic::AtomicU64>,
    /// The defaults the machines' servers answered, and the machines
    /// being asked.
    defaults: Slot<crate::defaults::ServerDefaults>,
    defaults_asking: Mutex<Vec<Arc<str>>>,
    /// Where the follows of notifications send what their servers
    /// stream: the task that folds it starts with the first follow.
    notice_messages: std::sync::OnceLock<UnboundedSender<crate::notifications::Msg>>,
    notes: UnboundedSender<Note>,
    next_request: AtomicU64,
    next_incarnation: AtomicU64,
    #[cfg(feature = "probe")]
    submit_bindings: AtomicU64,
    /// Chunk yields of every folder, see `Hub::chunk_yields`.
    #[cfg(feature = "probe")]
    yields: Arc<AtomicU64>,
    follows: Mutex<Follows>,
    /// Bounds the file requests that run, and counts those that run or
    /// wait.
    files: tokio::sync::Semaphore,
    background_files: tokio::sync::Semaphore,
    file_admission: Arc<tokio::sync::Semaphore>,
    background_file_admission: Arc<tokio::sync::Semaphore>,
    host_directories: Arc<tokio::sync::Semaphore>,
    document_images: tokio::sync::Semaphore,
    /// Bounds the uploads that run.
    uploads: tokio::sync::Semaphore,
    forks: Arc<tokio::sync::Semaphore>,
    volume_starts: Arc<tokio::sync::Semaphore>,
    /// What each machine's server offered lately, for [`Hub::models`].
    models: Mutex<FxHashMap<Arc<str>, KeptModels>>,
    garbage: Garbage,
    tasks: TaskTracker,
    cancel: CancellationToken,
    /// Where terminals come from, once the application sets it.
    terminals: std::sync::OnceLock<Arc<dyn TerminalSource>>,
}

/// What a terminal's task takes from the hub (see `terminal`).
pub(crate) struct TerminalRuntime {
    pub(crate) source: Option<Arc<dyn TerminalSource>>,
    pub(crate) wakes: Wakes,
    pub(crate) interval: Duration,
    pub(crate) cancel: CancellationToken,
}

/// The runtime and the UI's handle to it.
pub struct Hub {
    runtime: Option<Runtime>,
    inner: Arc<Inner>,
}

impl Hub {
    /// Starts the runtime and the directory's follow. Slots wake the UI
    /// through `wakes` when they are watched.
    ///
    /// # Panics
    /// When the operating system refuses to start the runtime's threads.
    pub fn new(source: Arc<dyn Source>, wakes: Wakes, config: Config) -> Self {
        let runtime = Builder::new_multi_thread()
            .worker_threads(config.workers.max(1))
            .thread_name("ev-live")
            .enable_all()
            .build()
            .unwrap_or_else(|e| panic!("ev-live: cannot start the runtime: {e}"));
        let empty = DirectorySnap::empty();
        let (notes, outcomes) = mpsc::unbounded_channel();
        let (control_tx, control) = mpsc::unbounded_channel();
        let archive_control = tokio::sync::watch::channel(crate::archives::Control::default()).0;
        let inner = Arc::new(Inner {
            handle: runtime.handle().clone(),
            source,
            directory: Slot::new(Arc::new(empty), &wakes),
            directory_control: control_tx,
            requests: Slot::new(Arc::new(Requests::default()), &wakes),
            notifications: Slot::new(Arc::default(), &wakes),
            projects: Slot::new(Arc::default(), &wakes),
            catalogs: Mutex::new(Catalogs::default()),
            archives: Slot::new(Arc::default(), &wakes),
            archive_control,
            archive_task: std::sync::Once::new(),
            #[cfg(feature = "probe")]
            archive_lists: Arc::default(),
            defaults: Slot::new(Arc::default(), &wakes),
            defaults_asking: Mutex::new(Vec::new()),
            notice_messages: std::sync::OnceLock::new(),
            notes,
            next_request: AtomicU64::new(0),
            next_incarnation: AtomicU64::new(0),
            #[cfg(feature = "probe")]
            submit_bindings: AtomicU64::new(0),
            #[cfg(feature = "probe")]
            yields: Arc::new(AtomicU64::new(0)),
            wakes,
            config,
            follows: Mutex::new(Follows::default()),
            files: tokio::sync::Semaphore::new(FILE_REQUESTS),
            background_files: tokio::sync::Semaphore::new(BACKGROUND_FILE_REQUESTS),
            file_admission: Arc::new(tokio::sync::Semaphore::new(FILE_REQUESTS + FILE_WAITING)),
            background_file_admission: Arc::new(tokio::sync::Semaphore::new(
                BACKGROUND_FILE_REQUESTS + FILE_WAITING,
            )),
            host_directories: Arc::new(tokio::sync::Semaphore::new(2)),
            document_images: tokio::sync::Semaphore::new(DOCUMENT_IMAGE_LIMIT),
            uploads: tokio::sync::Semaphore::new(UPLOADS),
            forks: Arc::new(tokio::sync::Semaphore::new(FORKS)),
            volume_starts: Arc::new(tokio::sync::Semaphore::new(VOLUME_STARTS)),
            models: Mutex::new(FxHashMap::default()),
            garbage: Garbage {
                items: Mutex::new(Vec::with_capacity(RETIRE_BACKLOG)),
                wake: Notify::new(),
                #[cfg(feature = "probe")]
                stats: RetireProbe::default(),
            },
            tasks: TaskTracker::new(),
            cancel: CancellationToken::new(),
            terminals: std::sync::OnceLock::new(),
        });
        let (tx, rx) = mpsc::channel(CHANNEL);
        let watch = inner.source.watch(inner.cancel.clone(), tx);
        inner.tasks.spawn_on(watch, &inner.handle);
        inner.tasks.spawn_on(
            directory_task(
                rx,
                control,
                inner.directory.clone(),
                inner.cancel.clone(),
                inner.config.publish_interval,
            ),
            &inner.handle,
        );
        inner.tasks.spawn_on(
            request::publish(outcomes, inner.requests.clone(), inner.cancel.clone()),
            &inner.handle,
        );
        inner
            .tasks
            .spawn_on(garbage_task(Arc::clone(&inner)), &inner.handle);
        Self {
            runtime: Some(runtime),
            inner,
        }
    }

    pub(crate) fn terminal_slot(&self) -> &std::sync::OnceLock<Arc<dyn TerminalSource>> {
        &self.inner.terminals
    }

    pub(crate) fn terminal_runtime(&self) -> TerminalRuntime {
        TerminalRuntime {
            source: self.inner.terminals.get().cloned(),
            wakes: self.inner.wakes.clone(),
            interval: self.inner.config.publish_interval,
            cancel: self.inner.cancel.clone(),
        }
    }

    /// Runs `task` on the hub's runtime, under its tracker.
    pub(crate) fn spawn_task(&self, task: impl std::future::Future<Output = ()> + Send + 'static) {
        self.inner.tasks.spawn_on(task, &self.inner.handle);
    }

    /// runs an owned service under the existing runtime and task tracker.
    /// the factory runs immediately and must return without blocking. Its
    /// future must not retain this Hub or its Inner. root cancellation is
    /// supplied, but plain hub teardown does not guarantee a completed join.
    pub fn spawn_owned<F, Fut>(&self, make: F)
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        self.spawn_task(make(self.inner.cancel.child_token()));
    }

    /// Resolves the route that supplied the session visible at Start. A stale
    /// click cannot open a room on a replacement for the same machine name.
    pub fn voice_route(
        &self,
        session: &SessionKey,
        shown: &SessionSnap,
    ) -> Option<(ev_client::Client, crate::DirectoryRoute)> {
        let origin = shown.voice_origin()?;
        let current = {
            let follows = self.inner.follows.lock();
            let entry = follows.by_key.get(session)?;
            if entry.opened == 0 || session.id != shown.id {
                return None;
            }
            entry.slot.load()
        };
        if current.voice_origin() != Some(origin) {
            return None;
        }
        self.inner.source.voice_route(&session.machine, origin)
    }

    /// Looks up a phone address on demand, without extending the health poll.
    pub fn phone_pairing(
        &self,
        machine: Arc<str>,
    ) -> crate::source::BoxFuture<'static, Result<Option<ev_client::pairing::Target>, RequestError>>
    {
        self.inner.source.phone_pairing(machine)
    }

    /// The archived sessions the library lists, filtered by the search
    /// [`Hub::set_archives`] set: see [`ArchiveSnap`](crate::ArchiveSnap).
    /// Empty while the library is closed.
    pub fn archives(&self) -> Slot<crate::archives::ArchiveSnap> {
        self.inner.archives.clone()
    }

    /// Opens (`open`) or closes the library and sets its `query`. While
    /// it is closed nothing is built and the snapshot is empty; while it
    /// is open, the snapshot follows the directory and the search. It
    /// returns at once.
    pub fn set_archives(&self, open: bool, query: &str) {
        if open {
            // a hub whose library is never opened has no task for it
            self.inner.archive_task.call_once(|| {
                let task = crate::archives::run(
                    self.inner.directory.clone(),
                    self.inner.archives.clone(),
                    self.inner.archive_control.subscribe(),
                    self.inner.cancel.clone(),
                    self.inner.config.publish_interval,
                    #[cfg(feature = "probe")]
                    Arc::clone(&self.inner.archive_lists),
                );
                self.inner.tasks.spawn_on(task, &self.inner.handle);
            });
        }
        let wanted = crate::archives::Control {
            open,
            query: query.into(),
        };
        self.inner.archive_control.send_if_modified(|current| {
            let changed = *current != wanted;
            if changed {
                *current = wanted;
            }
            changed
        });
    }

    /// How many archive lists the library's task collected (a test that
    /// proves a directory that moved without changing a record collects
    /// none).
    #[cfg(feature = "probe")]
    pub fn archive_lists_built(&self) -> u64 {
        self.inner
            .archive_lists
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Archives `key` with the subagents under it that are not archived
    /// yet, leaves first, one after another, and calls `done` from a
    /// runtime thread with how far it got. It starts at once and returns
    /// at once; the first step that fails stops the rest. The tree is
    /// read from the directory when the call is made.
    pub fn archive_session(
        &self,
        key: &SessionKey,
        mode: crate::ArchiveMode,
        done: impl FnOnce(crate::ArchiveReport) + Send + 'static,
    ) {
        let inner = Arc::clone(&self.inner);
        let key = key.clone();
        self.inner.handle.spawn(async move {
            let tree = crate::archive_ops::archive_tree(
                &crate::archive_ops::View::of(&inner.directory.load()),
                &key,
            );
            let mut report = crate::ArchiveReport {
                archived: Vec::new(),
                stopped: None,
                subagents: 0,
            };
            let Some(tree) = tree else {
                report.stopped = Some((
                    key,
                    crate::ArchiveError::Failed(RequestError::new("Session is no longer listed")),
                ));
                done(report);
                return;
            };
            report.subagents = tree.len() - 1;
            let owner = tree.last().cloned();
            for step_key in tree {
                let step = crate::ArchiveStep {
                    claim: mode.claim,
                    force: mode.discard.as_ref() == Some(&step_key),
                    owner: owner.as_ref() == Some(&step_key),
                };
                match inner.source.archive(step_key.clone(), step).await {
                    Ok(()) => report.archived.push(step_key),
                    Err(error) => {
                        report.stopped = Some((step_key, error));
                        break;
                    }
                }
            }
            done(report);
        });
    }

    /// What deleting `selection` would remove from the archived sessions
    /// `shown` lists, or why it cannot be planned, called on a runtime
    /// thread. Nothing is deleted.
    pub fn plan_delete(
        &self,
        shown: Arc<crate::ArchiveSnap>,
        selection: crate::Selection,
        done: impl FnOnce(Result<crate::DeletePlan, crate::PlanRefusal>) + Send + 'static,
    ) {
        let inner = Arc::clone(&self.inner);
        self.inner.handle.spawn(async move {
            let dir = inner.directory.load();
            let peers = inner.source.peers();
            done(crate::archive_ops::plan_delete(
                &dir,
                peers.as_deref(),
                &shown,
                &selection,
            ));
        });
    }

    /// Deletes what `plan` names, leaves first, after checking it against
    /// the directory again; a parent stays when a child of it could not
    /// be deleted. Calls `done` from a runtime thread. Each deletion is
    /// sent once; see [`DeleteError`](crate::DeleteError).
    pub fn delete_sessions(
        &self,
        plan: Arc<crate::DeletePlan>,
        done: impl FnOnce(crate::DeleteReport) + Send + 'static,
    ) {
        self.delete_sessions_reporting(plan, |_| {}, done);
    }

    /// As [`Hub::delete_sessions`], and `step` learns how many targets
    /// were dealt with (deleted, failed or kept), after each one. A
    /// machine that answered uncertainly or not at all gets nothing more:
    /// its remaining targets are in the report's `unsent`. A deletion
    /// that ends without a report (a panic) still reports, saying so.
    pub fn delete_sessions_reporting(
        &self,
        plan: Arc<crate::DeletePlan>,
        step: impl Fn(usize) + Send + 'static,
        done: impl FnOnce(crate::DeleteReport) + Send + 'static,
    ) {
        let inner = Arc::clone(&self.inner);
        self.inner.handle.spawn(async move {
            let ending = Ending { done: Some(done) };
            let mut report = crate::DeleteReport {
                removed: Vec::new(),
                failed: Vec::new(),
                kept: 0,
                unsent: Vec::new(),
                refused: None,
            };
            // the plan is frozen: every machine is listed again, and the
            // listings must still say what the reader confirmed. Nothing
            // is sent when a machine does not answer, the machines are
            // not the same, or a target changed.
            let dir = inner.directory.load();
            let fresh = match inner.source.relist().await {
                Err(why) => {
                    report.refused = Some(
                        format!("Could not refresh every machine; no sessions deleted: {why}")
                            .as_str()
                            .into(),
                    );
                    ending.finish(report);
                    return;
                }
                Ok(Some(listings)) => {
                    let names = crate::archive_ops::machine_names(
                        listings.iter().map(|(name, _)| Arc::clone(name)),
                    );
                    (crate::archive_ops::View::listed(&listings), names)
                }
                Ok(None) => {
                    if dir
                        .machines
                        .iter()
                        .any(|m| matches!(m.status, crate::MachineStatus::Lost(_)))
                    {
                        report.refused =
                            Some(crate::PlanRefusal::PeerOffline.to_string().as_str().into());
                        ending.finish(report);
                        return;
                    }
                    (
                        crate::archive_ops::View::of(&dir),
                        crate::archive_ops::machine_names(
                            dir.machines.iter().map(|m| Arc::clone(&m.name)),
                        ),
                    )
                }
            };
            if let Err(why) = crate::archive_ops::recheck(&fresh.0, &fresh.1, &plan) {
                report.refused = Some(why);
                ending.finish(report);
                return;
            }
            // the view decides who is whose parent while the deletions run
            let dir = fresh.0;
            let mut kept: rustc_hash::FxHashSet<SessionKey> = rustc_hash::FxHashSet::default();
            let mut silent: rustc_hash::FxHashSet<Arc<str>> = rustc_hash::FxHashSet::default();
            for (at, key) in plan.targets.iter().enumerate() {
                // a parent whose child stays cannot go
                let blocked = kept.iter().any(|child| {
                    dir.session(child).is_some_and(|s| {
                        matches!(dir.parent(s), crate::archive_ops::Parent::Found(p) if p.key == *key)
                    })
                });
                if blocked {
                    kept.insert(key.clone());
                    report.kept += 1;
                } else if silent.contains(&key.machine) {
                    // after an uncertain answer the machine may be down for
                    // minutes: nothing more is sent to it
                    kept.insert(key.clone());
                    report.unsent.push(key.clone());
                } else {
                    match inner.source.delete_session(key.clone()).await {
                        Ok(()) => report.removed.push(key.clone()),
                        Err(error) => {
                            if matches!(error, crate::DeleteError::Uncertain(_)) {
                                silent.insert(Arc::clone(&key.machine));
                            }
                            kept.insert(key.clone());
                            report.failed.push((key.clone(), error));
                        }
                    }
                }
                step(at + 1);
            }
            ending.finish(report);
        });
    }

    /// The directory of every session.
    pub fn directory(&self) -> Slot<DirectorySnap> {
        self.inner.directory.clone()
    }

    /// Asks the directory for all the children of `parent` (`expanded`)
    /// or for its first three again: the "View more" row of the sidebar.
    /// The state lives in the directory task, which publishes the rows
    /// again with the parent's tree rebuilt; nothing waits.
    pub fn expand_children(&self, parent: &SessionKey, expanded: bool) {
        let _ = self
            .inner
            .directory_control
            .send(DirectoryControl::Expand(parent.clone(), expanded));
    }

    /// Folds the children of `parent` (`folded`) or shows them again, the
    /// sidebar's fold control. A folded parent's row has no child rows;
    /// its [`Hidden`](crate::Hidden) says what they would have shown. The
    /// state lives in the directory task, like `expand_children`'s.
    pub fn fold_children(&self, parent: &SessionKey, folded: bool) {
        let _ = self
            .inner
            .directory_control
            .send(DirectoryControl::Fold(parent.clone(), folded));
    }

    /// Makes `filter` the one the directory's `shown` rows follow, the
    /// sidebar's search and its machine and project menus. The task
    /// computes the rows on the runtime and publishes them: 50,000
    /// sessions are never filtered on the UI thread. An empty filter
    /// ([`Filter::default`]) shows every session. While a filter is set
    /// the rows follow the directory's changes at most every
    /// [`FILTERED_EVERY`].
    pub fn set_directory_filter(&self, filter: Filter) {
        let _ = self
            .inner
            .directory_control
            .send(DirectoryControl::Filter(Box::new(filter)));
    }

    /// The wakes the slots signal.
    pub fn wakes(&self) -> &Wakes {
        &self.inner.wakes
    }

    /// How many times the folders of this hub gave up their worker
    /// between the chunks of a long batch. A long replay yields about
    /// once per chunk; a test reads this to check it does. Counted only
    /// with the `probe` feature: a normal build does not pay for it.
    #[cfg(feature = "probe")]
    pub fn chunk_yields(&self) -> u64 {
        self.inner.yields.load(Ordering::Relaxed)
    }

    /// Where retired snapshots were freed so far.
    #[cfg(feature = "probe")]
    #[doc(hidden)]
    pub fn retire_stats(&self) -> RetireStats {
        let stats = &self.inner.garbage.stats;
        RetireStats {
            caller_frees: stats.caller_frees.load(Ordering::Relaxed),
            runtime_frees: stats.runtime_frees.load(Ordering::Acquire),
            peak_backlog: stats.peak.load(Ordering::Relaxed),
        }
    }

    /// Waits for a completed retirement batch after `seen` frees.
    #[cfg(feature = "probe")]
    #[doc(hidden)]
    pub async fn retired_after(&self, seen: u64) {
        let stats = &self.inner.garbage.stats;
        loop {
            let mut waiting = std::pin::pin!(stats.progress.notified());
            waiting.as_mut().enable();
            if stats.runtime_frees.load(Ordering::Acquire) > seen {
                return;
            }
            waiting.await;
        }
    }

    /// Acquires the retirement gate without polling a running batch.
    #[cfg(feature = "probe")]
    #[doc(hidden)]
    pub async fn hold_retirement(&self) -> tokio::sync::OwnedSemaphorePermit {
        Arc::clone(&self.inner.garbage.stats.gate)
            .acquire_owned()
            .await
            .expect("retirement gate")
    }

    /// A gate after the next nonempty queue swap, before payload disposal.
    #[cfg(feature = "probe")]
    pub fn hold_next_retirement_batch(&self) -> Arc<RetireBatchGate> {
        let gate = Arc::new(RetireBatchGate {
            entered: std::sync::atomic::AtomicBool::new(false),
            reached: Notify::new(),
            proceed: tokio::sync::Semaphore::new(0),
        });
        let mut pending = self.inner.garbage.stats.after_take.lock();
        assert!(pending.is_none(), "one held retirement batch");
        *pending = Some(gate.clone());
        gate
    }

    /// Stops the runtime from freeing retired snapshots until the guard
    /// drops, as a runtime busy elsewhere would. Waits for a pass that is
    /// running to end first.
    #[cfg(feature = "probe")]
    #[doc(hidden)]
    pub fn stall_retirement(&self) -> tokio::sync::OwnedSemaphorePermit {
        loop {
            if let Ok(held) = Arc::clone(&self.inner.garbage.stats.gate).try_acquire_owned() {
                return held;
            }
            std::thread::yield_now();
        }
    }

    /// Reads timeline owner state after preceding priority controls ran.
    #[cfg(feature = "probe")]
    #[doc(hidden)]
    pub async fn timeline_owner(&self, key: &SessionKey) -> Option<crate::timeline::OwnerState> {
        let (reply, result) = oneshot::channel();
        {
            let follows = self.inner.follows.lock();
            follows
                .by_key
                .get(key)?
                .timeline_controls
                .send(TimelineControl::Inspect(reply))
                .ok()?;
        }
        result.await.ok()
    }

    /// Runtime tasks alive: four of the hub's own (the directory's source
    /// and folder, the outcomes of commands, and the garbage), two per
    /// follow, and one per session that has sent a command.
    pub fn tasks(&self) -> usize {
        self.inner.tasks.len()
    }

    /// The slot of `session`, starting its follow if it has none. It
    /// returns at once, with a `Connecting` snapshot for a new follow.
    pub fn open(&self, session: SessionKey) -> Slot<SessionSnap> {
        open_session(&self.inner, session)
    }

    /// Pins writes on this open follow to the registration that started it.
    pub fn pin_start_route(&self, session: &SessionKey, route: crate::DirectoryRoute) {
        let mut follows = self.inner.follows.lock();
        let entry = follows
            .by_key
            .get_mut(session)
            .filter(|e| e.opened > 0)
            .expect("pinning a started session requires an open follow");
        if let Some(old) = &entry.start_route {
            assert_eq!(old, &route, "an open follow cannot be retargeted");
        } else {
            entry.start_route = Some(route);
        }
    }

    /// Shows (`open`) or hides the child session under a `Child` row of
    /// `parent`'s rows. `call` is the id of that row, `RowBody::Child`.
    /// The row can also be one of an open child's own rows, as the
    /// parent's snapshot shows it: the child that holds it is asked.
    ///
    /// While it is shown, the parent's follow follows the child through
    /// the hub's own follow of that session, which a tab that has the
    /// child open shares, and splices the child's rows into the rows it
    /// publishes, right after the `Child` row and one level deeper than
    /// it, with ids that cannot collide with the parent's, another
    /// child's, or the same child's under another call (the child's ids
    /// are mixed with its session and the call). Revisions are the
    /// child's. A change to the child costs the child's change, and the
    /// published regions cover the splice. Hiding takes the rows out and
    /// releases the follow, except for a child that still runs, which is
    /// followed on until it stops. A call that names no `Child` row, and
    /// a session that is not open, change nothing. When `parent`'s last
    /// open is closed, every child it shows is released.
    pub fn inline_child(&self, parent: &SessionKey, call: RowId, open: bool) {
        let locals = self
            .inner
            .follows
            .lock()
            .by_key
            .get(parent)
            .filter(|entry| entry.opened > 0)
            .map(|entry| entry.locals.clone());
        if let Some(locals) = locals {
            let _ = locals.send(Local::Inline { call, open });
        }
    }

    /// Pins one call's captions to this follow and the owner that admitted it.
    pub fn voice_captions(
        &self,
        session: &SessionKey,
        owner: &crate::DirectoryRoute,
    ) -> Option<VoiceCaptions> {
        let mut follows = self.inner.follows.lock();
        let entry = follows.by_key.get_mut(session)?;
        if entry.opened == 0 || entry.slot.load().voice_origin() != Some(owner) {
            return None;
        }
        entry.voice_captions.cancel();
        entry.voice_captions = entry.cancel.child_token();
        Some(VoiceCaptions {
            slot: entry.slot.clone(),
            locals: entry.locals.clone(),
            owner: owner.clone(),
            valid: entry.voice_captions.clone(),
        })
    }

    /// The outcomes of commands: how many of each session wait, and what
    /// became of each command by its id until it is acknowledged. Decide
    /// what became of a command from its own outcome, never from the last
    /// error of its session.
    pub fn requests(&self) -> Slot<Requests> {
        self.inner.requests.clone()
    }

    /// Sends `command` to `session` and returns its id at once; it never
    /// waits for the runtime or the source. The command is queued behind
    /// the session's earlier ones and sent in order; its outcome comes
    /// back in [`Hub::requests`], never as a change of the transcript
    /// (that changes when the server's event arrives). A session that is
    /// not open fails at once, and a full queue refuses the command.
    /// Inputs and goal changes use the owner observed at this call. Use
    /// [`Hub::request_submit`] to retain a binding across input retries.
    /// A takeover must use [`Self::request_submit`] with the owner shown
    /// when the person confirmed it. Never infer that owner at dispatch.
    pub fn request(&self, session: &SessionKey, command: Command) -> RequestId {
        let binding = (!command.input_takes_control()
            && (command.is_input() || matches!(command, Command::Goal(_))))
        .then(|| self.submit_binding(session));
        request_in(&self.inner, session, command, binding)
    }

    /// Freezes the session identity currently shown for a new input.
    pub fn submit_binding(&self, session: &SessionKey) -> crate::SubmitBinding {
        #[cfg(feature = "probe")]
        self.inner.submit_bindings.fetch_add(1, Ordering::Relaxed);
        submit_binding_in(&self.inner, session)
    }

    /// Number of binding lookups, for frame-work regression tests.
    #[cfg(feature = "probe")]
    pub fn submit_binding_count(&self) -> u64 {
        self.inner.submit_bindings.load(Ordering::Relaxed)
    }

    /// Check an existing binding without allocating a new one during a frame.
    pub fn holds_binding(&self, binding: &crate::SubmitBinding) -> bool {
        holds_binding(&self.inner, binding)
    }

    /// Sends an input or its setup using the same observed session binding.
    pub fn request_submit(
        &self,
        session: &SessionKey,
        command: Command,
        binding: crate::SubmitBinding,
    ) -> RequestId {
        request_in(&self.inner, session, command, Some(binding))
    }

    /// Loads the blob `reference` of `session` (the hex hash an
    /// attachment names) and calls `done` with its bytes, or with why it
    /// could not, from a runtime thread. It never blocks the caller, and
    /// `done` must not block either. A blob is not a command: it has no
    /// request id and changes no outcome. To load from a thread that
    /// cannot borrow the hub, take [`Hub::blobs`].
    pub fn blob(
        &self,
        session: &SessionKey,
        reference: &str,
        done: impl FnOnce(Result<Arc<[u8]>, RequestError>) + Send + 'static,
    ) {
        self.blobs().load(session, reference, done);
    }

    /// A handle that loads blobs like [`Hub::blob`] and can be kept and
    /// used from any thread, such as a loader of images. After the hub
    /// shuts down a load drops its `done` without calling it.
    pub fn blobs(&self) -> Blobs {
        Blobs {
            inner: Arc::clone(&self.inner),
        }
    }

    /// A handle for document image loaders. Their reads use a separate
    /// concurrency bound from the editor's file reads and saves.
    pub fn document_images(&self) -> DocumentImages {
        DocumentImages {
            inner: Arc::clone(&self.inner),
        }
    }

    /// Starts a session on `machine` as `create` says (a directory, or a
    /// General session; model, effort and permissions empty take the
    /// server's defaults) and calls `done` with its key, or with why the
    /// server refused. It returns at once; `done` runs on a runtime thread
    /// and must not block. Asking again with the same `create.id` answers
    /// the same session, so a retry after an error that may have lost the
    /// answer cannot start a second one. The session is not followed: the
    /// caller opens it.
    pub fn create_session(
        &self,
        machine: &str,
        create: ev_client::Create,
        done: impl FnOnce(Result<crate::CreatedSession, RequestError>) + Send + 'static,
    ) {
        let inner = Arc::clone(&self.inner);
        let machine: Arc<str> = machine.into();
        self.inner.handle.spawn(async move {
            done(inner.source.create_session(machine, create).await);
        });
    }

    /// Asks whether `machine` has an assistant.
    pub fn has_assistant(&self, machine: &str, done: impl FnOnce(bool) + Send + 'static) {
        let asked = self.inner.source.has_assistant(machine.into());
        self.inner.handle.spawn(async move { done(asked.await) });
    }

    /// Asks `machine` for its assistant, which it creates on first use.
    pub fn assistant(
        &self,
        machine: &str,
        done: impl FnOnce(Result<crate::CreatedSession, RequestError>) + Send + 'static,
    ) {
        let asked = self.inner.source.assistant(machine.into());
        self.inner.handle.spawn(async move { done(asked.await) });
    }

    /// Captures the current registration for a volume launch and its retries.
    pub fn volume_start_route(&self, machine: &str) -> Option<crate::DirectoryRoute> {
        self.inner.source.directory_route(machine)
    }

    /// Captures the machine registration (or its absence) before queuing a picture.
    pub fn document_image_route(&self, machine: &str) -> Option<crate::DirectoryRoute> {
        self.inner.source.directory_route(machine)
    }

    /// Identifies the current registration of this machine, if any.
    pub fn registered_route(&self, machine: &str) -> Option<crate::DirectoryRoute> {
        self.inner.source.registered_route(machine)
    }

    /// Shows `text` in the feed of `session` as the message it starts with
    /// until the journal has it, or takes it back. The session must be open.
    pub fn show_opening(&self, session: &SessionKey, text: Option<&str>) {
        let follows = self.inner.follows.lock();
        if let Some(entry) = follows.by_key.get(session).filter(|e| e.opened > 0) {
            let _ = entry.locals.send(Local::Opening(text.map(Into::into)));
        }
    }

    /// Prepares the sources of `session` again and calls `done` once the
    /// server took the request; the session's events say how it goes.
    pub fn retry_workspace(
        &self,
        session: &SessionKey,
        done: impl FnOnce(Result<(), RequestError>) + Send + 'static,
    ) {
        let answer = self.inner.source.retry_workspace(session.clone());
        self.inner.handle.spawn(async move { done(answer.await) });
    }

    /// Starts a session from sources on `machine`. It completes once the
    /// server recorded the session, while the sources are still prepared; a
    /// server that records it last completes only when it is ready.
    pub fn create_volume_session(
        &self,
        machine: &str,
        route: Option<crate::DirectoryRoute>,
        create: ev_client::VolumeSessionCreate,
        progress: impl Fn(&str) + Send + 'static,
        done: impl FnOnce(Result<crate::CreatedSession, RequestError>) + Send + 'static,
    ) {
        self.start_volume(machine, route, create, Box::new(progress), done);
    }

    pub fn create_routed_volume_session(
        &self,
        scope: &crate::github_pulls::Scope,
        create: ev_client::VolumeSessionCreate,
        progress: impl Fn(&str) + Send + 'static,
        done: impl FnOnce(Result<crate::CreatedSession, RequestError>) + Send + 'static,
    ) {
        self.start_volume(
            &scope.machine,
            Some(scope.route.clone()),
            create,
            Box::new(progress),
            done,
        );
    }

    fn start_volume(
        &self,
        machine: &str,
        route: Option<crate::DirectoryRoute>,
        create: ev_client::VolumeSessionCreate,
        progress: Box<dyn Fn(&str) + Send>,
        done: impl FnOnce(Result<crate::CreatedSession, RequestError>) + Send + 'static,
    ) {
        let Ok(permit) = Arc::clone(&self.inner.volume_starts).try_acquire_owned() else {
            self.inner.handle.spawn(async move {
                done(Err(RequestError::new("too many volume preparations")));
            });
            return;
        };
        let inner = Arc::clone(&self.inner);
        let machine: Arc<str> = machine.into();
        self.inner.handle.spawn(async move {
            let answer = match route {
                Some(route) => {
                    inner
                        .source
                        .create_routed_volume_session(machine, route, create, progress)
                        .await
                }
                None => {
                    inner
                        .source
                        .create_volume_session(machine, create, progress)
                        .await
                }
            };
            drop(permit);
            done(answer);
        });
    }

    /// Reads nonblocking question card `question` of `session` and the
    /// target its operations name, verbatim from the owner, and calls
    /// `done` on a runtime thread. Keep the operation built from it
    /// before sending it with [`Command::QuestionOperation`].
    pub fn question(
        &self,
        session: &SessionKey,
        question: &str,
        done: impl FnOnce(Result<ev_protocol::async_question::Detail, RequestError>) + Send + 'static,
    ) {
        let future = self
            .inner
            .source
            .question(session.clone(), question.to_owned());
        self.inner.handle.spawn(async move {
            done(future.await);
        });
    }

    /// Forks `source` on its machine. Persist the request, including its IDs
    /// and image bytes, before calling. No claim, follow, or automatic retry
    /// occurs. An outer error means creation was not confirmed by this call;
    /// [`Forked`] names the target even if its first input could not be sent.
    /// Returns at once and calls `done` on the runtime. If all fork slots
    /// are in use, it refuses rather than queueing more frozen payloads.
    pub fn fork(
        &self,
        source: &SessionKey,
        request: ForkRequest,
        done: impl FnOnce(Result<Forked, RequestError>) + Send + 'static,
    ) {
        let Ok(permit) = Arc::clone(&self.inner.forks).try_acquire_owned() else {
            self.inner.handle.spawn(async move {
                done(Err(RequestError::new("too many fork requests")));
            });
            return;
        };
        let future = self.inner.source.fork(source.clone(), request);
        self.inner.handle.spawn(async move {
            let answer = future.await;
            drop(permit);
            done(answer);
        });
    }

    /// The models and efforts the server of `machine` offers a session,
    /// for the composer's pickers. It returns at once; `done` runs on a
    /// runtime thread with the answer, or with why there is none (the
    /// machine is not known, the server did not answer).
    ///
    /// An answer is kept for [`MODELS_TTL`], so opening a picker twice
    /// asks the server once; a failure is not kept. The list changes
    /// when the server's settings do, so a picker that stays open does
    /// not need to ask again.
    pub fn models(
        &self,
        machine: &str,
        done: impl FnOnce(Result<Arc<Models>, RequestError>) + Send + 'static,
    ) {
        let inner = Arc::clone(&self.inner);
        let machine: Arc<str> = machine.into();
        self.inner.handle.spawn(async move {
            let cached = inner
                .models
                .lock()
                .get(&machine)
                .filter(|(at, _)| at.elapsed() < MODELS_TTL)
                .map(|(_, models)| Arc::clone(models));
            if let Some(models) = cached {
                done(Ok(models));
                return;
            }
            let answer = inner
                .source
                .models(Arc::clone(&machine))
                .await
                .map(Arc::new);
            if let Ok(models) = &answer {
                inner
                    .models
                    .lock()
                    .insert(machine, (Instant::now(), Arc::clone(models)));
            }
            done(answer);
        });
    }

    /// Asks the provider configuration of `machine`'s server and calls
    /// `done` with it, from a runtime thread. It returns at once.
    fn ask_providers(
        &self,
        machine: &str,
        request: ProviderRequest,
        done: impl FnOnce(Result<Arc<Providers>, ProviderError>) + Send + 'static,
    ) {
        let future = self.inner.source.providers(machine.into(), request);
        self.inner
            .handle
            .spawn(async move { done(future.await.map(Arc::new)) });
    }

    /// Reads the provider configuration of `machine`: connections,
    /// defaults, what is in force, the catalog, and whether this viewer's
    /// own server is the machine.
    pub fn provider_settings(
        &self,
        machine: &str,
        done: impl FnOnce(Result<Arc<Providers>, ProviderError>) + Send + 'static,
    ) {
        self.ask_providers(machine, ProviderRequest::Read, done);
    }

    /// Writes connections and defaults over the `revision` the caller
    /// read; a server that changed since refuses with
    /// [`ProviderError::conflict`]. Only the machine's own owner may.
    pub fn put_provider_settings(
        &self,
        machine: &str,
        revision: &str,
        config: ev_client::provider_settings::Config,
        done: impl FnOnce(Result<Arc<Providers>, ProviderError>) + Send + 'static,
    ) {
        let request = ProviderRequest::Settings {
            revision: revision.to_owned(),
            config,
        };
        self.ask_providers(machine, request, done);
    }

    /// Writes only the defaults, which any machine's reader may.
    pub fn put_provider_defaults(
        &self,
        machine: &str,
        revision: &str,
        defaults: ev_client::provider_settings::Defaults,
        done: impl FnOnce(Result<Arc<Providers>, ProviderError>) + Send + 'static,
    ) {
        let request = ProviderRequest::Defaults {
            revision: revision.to_owned(),
            defaults,
        };
        self.ask_providers(machine, request, done);
    }

    /// Sets the login of the connection `id`. The key goes to the server
    /// and is not kept here.
    pub fn set_provider_auth(
        &self,
        machine: &str,
        revision: &str,
        id: &str,
        source: ev_client::provider_settings::AuthSource,
        key: String,
        done: impl FnOnce(Result<Arc<Providers>, ProviderError>) + Send + 'static,
    ) {
        let request = ProviderRequest::Auth {
            revision: revision.to_owned(),
            id: id.to_owned(),
            source,
            key,
        };
        self.ask_providers(machine, request, done);
    }

    /// Regenerates the AI title and summary of `session` and calls `done`
    /// with the label the server wrote, from a runtime thread. It returns
    /// at once, and it is not a command: it is not queued behind the
    /// session's commands (a model's call takes minutes), needs no
    /// control, and has no request id. With `replace_title`, the custom
    /// title the caller saw (`SessionFacts::meta_title` and its
    /// `Edited` record are in the transcript's state), a successful
    /// refresh also clears it unless a newer one replaced it meanwhile;
    /// see [`Refreshed::title_reset`]. The new label shows in the
    /// snapshot's facts when the server's event arrives.
    pub fn refresh_label(
        &self,
        session: &SessionKey,
        replace_title: Option<ev_protocol::Edited>,
        done: impl FnOnce(Result<Refreshed, RequestError>) + Send + 'static,
    ) {
        let future = self
            .inner
            .source
            .refresh_label(session.clone(), replace_title);
        self.inner.handle.spawn(async move { done(future.await) });
    }

    /// Runs `work` on the runtime's blocking threads and calls `done` with
    /// its result there. It returns at once. For work the window must not
    /// do on its own thread, such as parsing a document it previews; the
    /// caller ties the answer to what it asked for.
    pub fn compute<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(T) + Send + 'static,
    ) {
        self.inner.handle.spawn_blocking(move || done(work()));
    }

    /// Asks the memory store of `machine` and calls `done` with its
    /// answer, from a runtime thread. It returns at once. These are not
    /// commands: no control, no request id.
    fn ask_memory(
        &self,
        machine: &str,
        request: MemoryRequest,
        done: impl FnOnce(Result<MemoryAnswer, RequestError>) + Send + 'static,
    ) {
        let future = self.inner.source.memory(machine.into(), request);
        self.inner.handle.spawn(async move { done(future.await) });
    }

    /// The facts `session` sees: its own, its project's and the
    /// machine's, forgotten ones too, with the store's sequence number
    /// to watch from. A server with memory off refuses. The panel also
    /// reads [`SessionFacts::memory`](crate::SessionFacts), which is what
    /// the session met; this is the store as it is now.
    pub fn session_memory(
        &self,
        session: &SessionKey,
        done: impl FnOnce(Result<Arc<MemoryList>, RequestError>) + Send + 'static,
    ) {
        let request = MemoryRequest::Session(session.id.to_string());
        self.ask_memory(&session.machine, request, move |answer| {
            done(answer.and_then(list));
        });
    }

    /// The facts of the machine (`level` `machine`) or of a project
    /// (`level` `project`, `scope` its key).
    pub fn scope_memory(
        &self,
        machine: &str,
        level: &str,
        scope: &str,
        done: impl FnOnce(Result<Arc<MemoryList>, RequestError>) + Send + 'static,
    ) {
        let request = MemoryRequest::Scope {
            level: level.into(),
            scope: scope.into(),
        };
        self.ask_memory(machine, request, move |answer| done(answer.and_then(list)));
    }

    /// Adds a fact as a person and answers it as the store recorded it.
    pub fn add_fact(
        &self,
        machine: &str,
        draft: FactDraft,
        done: impl FnOnce(Result<Arc<Fact>, RequestError>) + Send + 'static,
    ) {
        self.ask_memory(machine, MemoryRequest::Add(draft), move |answer| {
            done(answer.and_then(fact));
        });
    }

    /// Changes a fact as a person (edit, pin, forget, move to a level or
    /// scope, or `revert` to a version) and answers it as it is now.
    pub fn change_fact(
        &self,
        machine: &str,
        id: &str,
        change: FactChange,
        done: impl FnOnce(Result<Arc<Fact>, RequestError>) + Send + 'static,
    ) {
        let request = MemoryRequest::Change {
            id: id.into(),
            change,
        };
        self.ask_memory(machine, request, move |answer| done(answer.and_then(fact)));
    }

    /// Every version of a fact, oldest first; `session` adds those in
    /// that session's log.
    pub fn fact_history(
        &self,
        machine: &str,
        id: &str,
        session: &str,
        done: impl FnOnce(Result<Arc<[Version]>, RequestError>) + Send + 'static,
    ) {
        let request = MemoryRequest::History {
            id: id.into(),
            session: session.into(),
        };
        self.ask_memory(machine, request, move |answer| {
            done(answer.and_then(|answer| match answer {
                MemoryAnswer::Versions(versions) => Ok(versions),
                _ => Err(RequestError::new("the store answered something else")),
            }));
        });
    }

    /// The open proposals of the machine's consolidation.
    pub fn proposals(
        &self,
        machine: &str,
        done: impl FnOnce(Result<Arc<[Proposal]>, RequestError>) + Send + 'static,
    ) {
        self.ask_memory(machine, MemoryRequest::Proposals, move |answer| {
            done(answer.and_then(|answer| match answer {
                MemoryAnswer::Proposals(list) => Ok(list),
                _ => Err(RequestError::new("the store answered something else")),
            }));
        });
    }

    /// Accepts or rejects a proposal.
    pub fn decide_proposal(
        &self,
        machine: &str,
        id: &str,
        accept: bool,
        done: impl FnOnce(Result<(), RequestError>) + Send + 'static,
    ) {
        let request = MemoryRequest::Decide {
            id: id.into(),
            accept,
        };
        self.ask_memory(machine, request, move |answer| done(answer.map(drop)));
    }

    /// Follows the versions the memory store of `machine` writes after
    /// `after` (the `seq` of [`MemoryList`], from
    /// [`Hub::session_memory`]), calling `on_event` from a runtime thread
    /// for each, in order: [`MemoryEvent::Version`] for a fact that
    /// changed, [`MemoryEvent::Ready`] when the replay of what was
    /// missed ends, [`MemoryEvent::Lost`] when the connection ends. It
    /// connects again by itself, after a delay that doubles from half a
    /// second to half a minute and starts over once the cursor advances.
    /// Repeated decode errors at the same cursor end the watch with
    /// [`MemoryEvent::Failed`]. It returns at once. The watch also ends when the returned
    /// [`MemoryWatch`] is stopped or dropped, or the hub shuts down.
    pub fn watch_memory(
        &self,
        machine: &str,
        after: u64,
        on_event: impl FnMut(MemoryEvent) + Send + 'static,
    ) -> MemoryWatch {
        let cancel = self.inner.cancel.child_token();
        let task = follow_memory(
            Arc::clone(&self.inner.source),
            machine.into(),
            after,
            Box::new(on_event),
            cancel.clone(),
        );
        self.inner.tasks.spawn_on(task, &self.inner.handle);
        MemoryWatch { cancel }
    }

    /// Watches the facts of a memory panel's `scope`: they are listed,
    /// built into rows on the runtime and published in the watch's slot,
    /// which wakes the window, and listed again when the store changes.
    /// Changes go through [`MemoryListWatch::act`](
    /// crate::memory::MemoryListWatch::act). It returns at once; dropping
    /// the watch ends it.
    pub fn watch_memory_list(
        &self,
        scope: crate::memory::MemoryScope,
    ) -> crate::memory::MemoryListWatch {
        crate::memory::MemoryListWatch::start(
            Arc::clone(&self.inner.source),
            &self.inner.tasks,
            &self.inner.handle,
            &self.inner.wakes,
            self.inner.cancel.child_token(),
            scope,
        )
    }

    /// Opens a memory watch on a capability already selected by a
    /// completed machine check. Reads, stream and writes share it.
    pub fn watch_memory_list_bound(
        &self,
        scope: crate::MemoryScope,
        connection: Arc<crate::MemoryConnection>,
    ) -> crate::MemoryListWatch {
        crate::memory::MemoryListWatch::start_bound(
            Arc::clone(&self.inner.source),
            &self.inner.tasks,
            &self.inner.handle,
            &self.inner.wakes,
            self.inner.cancel.child_token(),
            scope,
            Some(connection),
        )
    }

    /// Polls `machine`'s server for what its machine is doing while the
    /// watch lives: see [`crate::machine`]. Dropping the watch ends the
    /// poll.
    pub fn watch_machine(&self, machine: &str) -> MachineWatch {
        MachineWatch::start(
            Arc::clone(&self.inner.source),
            (&self.inner.tasks, &self.inner.handle, &self.inner.wakes),
            self.directory(),
            self.inner.cancel.child_token(),
            machine.into(),
        )
    }

    /// The unread notifications of the machines [`Hub::watch_notifications`]
    /// follows: see [`Notifications`](crate::notifications::Notifications).
    pub fn notifications(&self) -> Slot<crate::notifications::Notifications> {
        self.inner.notifications.clone()
    }

    /// The live projects of the machines that answered
    /// [`Hub::refresh_projects`]: see [`Projects`](crate::projects::Projects).
    pub fn projects(&self) -> Slot<crate::projects::Projects> {
        self.inner.projects.clone()
    }

    /// The repositories of the sessions filed under project `id`, read
    /// from the newest directory on the runtime: what a project page
    /// shows one memory panel for. `done` runs on a runtime thread.
    pub fn project_repositories(
        &self,
        id: &str,
        done: impl FnOnce(Arc<[crate::projects::ProjectRepo]>) + Send + 'static,
    ) {
        let (directory, id) = (self.directory(), Arc::<str>::from(id));
        self.inner.handle.spawn(async move {
            let snap = directory.load();
            let found = crate::projects::repositories(snap.rows.iter().map(|s| &**s), &id);
            done(found.into());
        });
    }

    /// Asks `machine`'s server for its catalog of projects and publishes
    /// the merged result in [`Hub::projects`]. It returns at once. A
    /// machine already being asked is not asked again. A failure keeps
    /// the catalog the machine last answered with and is published too,
    /// recorded beside it until the machine answers. Not a command: it
    /// belongs to no session, so it is not [`Hub::request`].
    pub fn refresh_projects(&self, machine: &str) {
        let machine: Arc<str> = machine.into();
        {
            let mut catalogs = self.inner.catalogs.lock();
            if catalogs.asking.contains(&machine) {
                return;
            }
            catalogs.asking.push(Arc::clone(&machine));
        }
        let inner = Arc::clone(&self.inner);
        self.inner.handle.spawn(async move {
            let answer = inner.source.work_projects(Arc::clone(&machine)).await;
            let mut catalogs = inner.catalogs.lock();
            // the ask ends before the publish: a reader that takes the
            // snapshot sees it ended
            catalogs.asking.retain(|m| *m != machine);
            catalogs.failed.retain(|(m, _)| *m != machine);
            match answer {
                Ok(projects) => match catalogs.answered.iter_mut().find(|(m, _)| *m == machine) {
                    Some(known) => known.1 = projects,
                    None => catalogs.answered.push((machine, projects)),
                },
                Err(error) => catalogs
                    .failed
                    .push((machine, error.to_string().as_str().into())),
            }
            let merged = crate::projects::Projects::merge(&catalogs.answered, &catalogs.failed);
            // under the lock: two machines answering at once must not
            // publish over each other's answer
            inner.projects.publish(Arc::new(merged));
        });
    }

    /// The defaults of the machines' servers that answered
    /// [`Hub::ask_server_defaults`]: see
    /// [`ServerDefaults`](crate::defaults::ServerDefaults). A watched slot
    /// wakes the UI when an answer arrives.
    pub fn server_defaults(&self) -> Slot<crate::defaults::ServerDefaults> {
        self.inner.defaults.clone()
    }

    /// Asks `machine`'s server for the defaults it starts a session with
    /// (`/v1/info`) and publishes the answer, or the failure, in
    /// [`Hub::server_defaults`]. It returns at once; a machine already
    /// being asked is not asked again. Not a command: it belongs to no
    /// session.
    pub fn ask_server_defaults(&self, machine: &str) {
        let machine: Arc<str> = machine.into();
        {
            let mut asking = self.inner.defaults_asking.lock();
            if asking.contains(&machine) {
                return;
            }
            asking.push(Arc::clone(&machine));
        }
        let inner = Arc::clone(&self.inner);
        self.inner.handle.spawn(async move {
            let answer = inner
                .source
                .info(Arc::clone(&machine))
                .await
                .map(|info| info.defaults)
                .map_err(|e| Arc::from(e.to_string().as_str()));
            // folded under the lock: two machines answering at once must
            // not publish over each other's answer
            let mut asking = inner.defaults_asking.lock();
            let next = inner.defaults.load().with(&machine, answer);
            inner.defaults.publish(Arc::new(next));
            asking.retain(|m| *m != machine);
        });
    }

    /// Whether some machine is being asked for its projects by
    /// [`Hub::refresh_projects`]: a list of projects that is still
    /// loading says so.
    pub fn projects_asking(&self) -> bool {
        !self.inner.catalogs.lock().asking.is_empty()
    }

    /// Follows the notifications `machine`'s server raises and keeps
    /// them in [`Hub::notifications`], until the returned
    /// [`NotificationsWatch`] is stopped or dropped or the hub shuts
    /// down. It returns at once, and connects again by itself after a
    /// delay that doubles from half a second to half a minute. Follow a
    /// machine once: a second watch of it would send everything twice.
    pub fn watch_notifications(&self, machine: &str) -> NotificationsWatch {
        let messages = self
            .inner
            .notice_messages
            .get_or_init(|| {
                let (tx, rx) = mpsc::unbounded_channel();
                let task = crate::notifications::run(
                    rx,
                    self.inner.notifications.clone(),
                    self.inner.cancel.clone(),
                );
                self.inner.tasks.spawn_on(task, &self.inner.handle);
                tx
            })
            .clone();
        let machine: Arc<str> = machine.into();
        let cancel = self.inner.cancel.child_token();
        let task = crate::notifications::follow(
            Arc::clone(&self.inner.source),
            Arc::clone(&machine),
            messages,
            cancel.clone(),
        );
        self.inner.tasks.spawn_on(task, &self.inner.handle);
        NotificationsWatch {
            cancel,
            machine,
            inner: Arc::downgrade(&self.inner),
        }
    }

    /// Asks `machine`'s server to mark the notifications of `ids` read
    /// and calls `done` from a runtime thread with its answer. It returns
    /// at once. The notifications leave [`Hub::notifications`] when the
    /// server's stream says they are read, not when this answers.
    ///
    /// Not a command, so not [`Hub::request`]: a command belongs to one
    /// open session, waits in that session's queue, needs the control of
    /// the session, and has its outcome in [`Requests`], found by the
    /// session and a request id. This acts on a machine's inbox, across
    /// sessions that may not be open and that this client does not
    /// control; nothing about it is ordered with a session's commands,
    /// and its answer belongs to the entries that asked, which the
    /// window ties to the entry and a generation in `done`.
    pub fn read_notifications(
        &self,
        machine: &str,
        ids: Vec<String>,
        done: impl FnOnce(Result<(), RequestError>) + Send + 'static,
    ) {
        let future = self.inner.source.read_notifications(machine.into(), ids);
        self.inner.handle.spawn(async move { done(future.await) });
    }

    /// Runs one action of a notification on `machine`'s server and calls
    /// `done` from a runtime thread with its answer, which is
    /// [`RequestError::NotController`] when another client controls the
    /// session (send the same `act` with `claim` set to take control). It
    /// returns at once. Not a command, for the reasons of
    /// [`Hub::read_notifications`]: the server resolves the notification's
    /// session itself, and the same `act.key` sent again does not run
    /// twice.
    pub fn act_notification(
        &self,
        machine: &str,
        act: ev_client::Act,
        done: impl FnOnce(Result<(), RequestError>) + Send + 'static,
    ) {
        let future = self.inner.source.act_notification(machine.into(), act);
        self.inner.handle.spawn(async move { done(future.await) });
    }

    /// Uploads `image` to `session` and calls `done` with the attachment
    /// (named as the image is) or a typed [`UploadError`], from a runtime
    /// thread. `progress` learns how many bytes went out, from a runtime
    /// thread too. It returns at once. It is not a command: it needs no
    /// control and has no request id. The attachment goes with
    /// [`Command::Submit`]. At most [`UPLOADS`] images upload at
    /// once; the rest wait.
    pub fn upload(
        &self,
        session: &SessionKey,
        image: Image,
        progress: impl Fn(usize) + Send + Sync + 'static,
        done: impl FnOnce(Result<Attachment, UploadError>) + Send + 'static,
    ) {
        let binding = self.submit_binding(session);
        self.upload_bound(session, image, binding, progress, done);
    }

    /// Uploads using the same owner binding as the eventual input.
    pub fn upload_bound(
        &self,
        session: &SessionKey,
        image: Image,
        binding: crate::SubmitBinding,
        progress: impl Fn(usize) + Send + Sync + 'static,
        done: impl FnOnce(Result<Attachment, UploadError>) + Send + 'static,
    ) {
        let inner = Arc::clone(&self.inner);
        let session = session.clone();
        let progress: Arc<dyn Fn(usize) + Send + Sync> = Arc::new(progress);
        self.inner.handle.spawn(async move {
            let name: Arc<str> = image.name.as_str().into();
            if session != binding.0.session {
                done(Err(UploadError::Failed {
                    name,
                    reason: "The selected session changed.".into(),
                }));
                return;
            }
            let answer = upload_in(&inner, session, image, progress, binding.clone()).await;
            if answer.is_ok() && !holds_binding(&inner, &binding) {
                done(Err(UploadError::Failed {
                    name,
                    reason: "The session owner changed; retry the image.".into(),
                }));
            } else {
                done(answer);
            }
        });
    }

    /// Reads the repository on the named machine under the file request bound.
    pub fn git_review(
        &self,
        machine: Arc<str>,
        query: ev_protocol::git_review::Query,
        done: impl FnOnce(Result<Arc<ev_protocol::git_review::Answer>, RequestError>) + Send + 'static,
    ) {
        let future = self.inner.source.git_review(machine, query);
        self.files(future, done);
    }

    pub fn github_pulls(
        &self,
        machine: Arc<str>,
        request: crate::github_pulls::Request,
        done: impl FnOnce(Result<Arc<crate::github_pulls::Reply>, RequestError>) + Send + 'static,
    ) {
        self.files(self.inner.source.github_pulls(machine, request), done);
    }

    /// Names-only work has its own admission bound and never queues behind Files.
    /// With `retry_busy` a saturated server is asked again until `request` is
    /// cancelled, so the latest demand settles without another keystroke.
    pub fn host_directories(
        &self,
        machine: Arc<str>,
        path: String,
        request: CancellationToken,
        retry_busy: bool,
        done: impl FnOnce(crate::HostDirectoryReply) + Send + 'static,
    ) {
        let permits = Arc::clone(&self.inner.host_directories);
        let source = Arc::clone(&self.inner.source);
        let cancel = self.inner.cancel.clone();
        self.inner.tasks.spawn_on(
            async move {
                let reply = tokio::select! {
                    biased;
                    () = request.cancelled() => return,
                    () = cancel.cancelled() => return,
                    reply = host_directories(&*source, &permits, &machine, &path, retry_busy) => reply,
                };
                done(reply);
            },
            &self.inner.handle,
        );
    }

    /// Runs `moved` once `route` no longer reaches its machine, unless
    /// `cancel` comes first.
    pub fn on_route_retired(
        &self,
        route: crate::DirectoryRoute,
        cancel: CancellationToken,
        moved: impl FnOnce() + Send + 'static,
    ) {
        let shutdown = self.inner.cancel.clone();
        self.inner.tasks.spawn_on(
            async move {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => {}
                    () = shutdown.cancelled() => {}
                    () = route.retired() => moved(),
                }
            },
            &self.inner.handle,
        );
    }

    /// One directory of `session`'s workspace for the Files tab: `path`
    /// is relative to the workspace, empty for its root. `done` runs on a
    /// runtime thread with the listing (shared, not copied) or why there
    /// is none; it returns at once. The listing may say `git_deferred`
    /// (its entries carry no git status: ask [`Hub::file_status`]) and
    /// `truncated` (the server's limit). Not a command: it needs no
    /// control, has no request id and is not queued behind the session's
    /// commands.
    ///
    /// At most [`FILE_REQUESTS`] file requests run at once, and at most
    /// [`FILE_WAITING`] more wait for one to end; past that a request
    /// fails at once with "too many file requests". Directory and Git
    /// status work cannot fill the slots reserved for reads and saves.
    pub fn list_dir(
        &self,
        session: &SessionKey,
        path: &str,
        done: impl FnOnce(Result<Arc<DirectoryListing>, RequestError>) + Send + 'static,
    ) {
        let future = self.inner.source.list_dir(session.clone(), path.to_owned());
        self.files(future, done);
    }

    /// Like [`Hub::list_dir`], but keeps the endpoint identity until the
    /// directory is adopted on the UI thread. The caller advances `refresh`
    /// when a refresh joins this read; each GET samples it before dispatch.
    pub fn list_dir_routed(
        &self,
        session: &SessionKey,
        path: &str,
        refresh: Arc<AtomicU64>,
        done: impl FnOnce(crate::FolderRead) + Send + 'static,
    ) {
        let future = self
            .inner
            .source
            .list_dir_routed(session.clone(), path.to_owned(), refresh);
        run_file(
            &self.inner,
            FileClass::Background,
            None,
            future,
            move |answer| {
                done(match answer {
                    Ok(folder) => folder.map(Arc::new),
                    Err(error) => crate::FolderRead::unstamped(Err(error)),
                });
            },
        );
    }

    /// Git status of the names of one directory that [`Hub::list_dir`]
    /// listed with `git_deferred`: clean names are absent. It follows the
    /// rules of [`Hub::list_dir`].
    pub fn file_status(
        &self,
        session: &SessionKey,
        path: &str,
        done: impl FnOnce(Result<Arc<DirectoryStatus>, RequestError>) + Send + 'static,
    ) {
        let future = self
            .inner
            .source
            .file_status(session.clone(), path.to_owned());
        self.files(future, done);
    }

    /// Status for an accepted listing. A routed source must use the same
    /// endpoint, and the reply must still be current when the caller adopts it.
    pub fn file_status_for_listing(
        &self,
        session: &SessionKey,
        path: &str,
        route: Option<crate::FolderRoute>,
        done: impl FnOnce(crate::FolderRead<Arc<DirectoryStatus>>) + Send + 'static,
    ) {
        let source = &self.inner.source;
        let future = match &route {
            Some(route) => {
                source.file_status_routed(session.clone(), path.to_owned(), route.clone())
            }
            None => source.file_status(session.clone(), path.to_owned()),
        };
        self.files(future, move |answer| {
            done(crate::FolderRead {
                answer,
                current: route.map(|route| route.0),
                dispatched_refresh: None,
            });
        });
    }

    /// The file requests of this hub as a handle that can be kept and
    /// cloned, for a worker or an adapter that outlives a borrow of the
    /// hub: the same bound, the same runtime.
    pub fn file_requests(&self) -> FileRequests {
        FileRequests {
            inner: Arc::clone(&self.inner),
        }
    }

    /// The text of one file of `session`'s workspace (`path` is relative
    /// to it) with the version the server gives it, for a file tab. `done`
    /// runs on a runtime thread with the file (shared, not copied) or the
    /// typed reason there is none: a file the server does not serve as
    /// text (binary, over [`MAX_FILE_BYTES`]), a missing one, or a failed
    /// request. It follows the bound of [`Hub::list_dir`]; the session's
    /// machine decides the transport, remote machines included.
    pub fn read_file(
        &self,
        session: &SessionKey,
        path: &str,
        done: impl FnOnce(Result<Arc<FileContent>, FileReadError>) + Send + 'static,
    ) {
        self.file_requests().read_file(session, path, done);
    }

    /// Saves `file.content` as `file.path` of `session`'s workspace if
    /// the file still has `file.version` (the one a read gave), once: a
    /// save is never sent again. `done` runs on a runtime thread with
    /// the saved file and its new version, or a [`SaveError`]: a
    /// version conflict carries what the server has now and writes
    /// nothing; a lost connection is `Uncertain`. It follows the bound of
    /// [`Hub::list_dir`].
    pub fn save_file(
        &self,
        session: &SessionKey,
        file: FileContent,
        done: impl FnOnce(Result<Arc<FileContent>, SaveError>) + Send + 'static,
    ) {
        self.file_requests().save_file(session, file, done);
    }

    /// Runs a file request under the bound on how many run and wait.
    fn files<T: Send + 'static, E: From<RequestError> + Send + 'static>(
        &self,
        future: BoxFuture<'static, Result<T, E>>,
        done: impl FnOnce(Result<Arc<T>, E>) + Send + 'static,
    ) {
        run_files(&self.inner, FileClass::Background, future, done);
    }

    /// Bind the presented follow origin to the live one-shot registration.
    pub fn transcript_route(
        &self,
        machine: &str,
        origin: &crate::DirectoryRoute,
    ) -> Result<crate::DirectoryRoute, RequestError> {
        self.inner
            .source
            .transcript_route(machine, origin)
            .ok_or_else(|| RequestError::new(crate::source::START_ROUTE_LOST))
    }

    /// Capture one transcript over its bound registration on the bounded file lane.
    pub fn transcript(
        &self,
        session: &SessionKey,
        expected: String,
        route: crate::DirectoryRoute,
        done: impl FnOnce(Result<String, RequestError>) + Send + 'static,
    ) {
        let future = self
            .inner
            .source
            .transcript(session.clone(), expected, route);
        run_file(&self.inner, FileClass::Interactive, None, future, done);
    }

    /// Reads the journal lines that follow the ones `reader` has, over the
    /// bound registration, and folds them off the caller's thread. `done`
    /// gets the reader back, with what the page adds: nothing at the end.
    pub fn journal(
        &self,
        session: &SessionKey,
        expected: String,
        route: crate::DirectoryRoute,
        mut reader: Box<crate::journal::JournalReader>,
        done: impl FnOnce(
            Box<crate::journal::JournalReader>,
            Result<crate::journal::JournalPage, RequestError>,
        ) + Send
        + 'static,
    ) {
        let page = self
            .inner
            .source
            .records(session.clone(), expected, route, reader.after());
        self.inner.handle.spawn(async move {
            match page.await {
                Ok(bytes) => {
                    tokio::task::spawn_blocking(move || {
                        let page = reader.read(&bytes);
                        done(reader, Ok(page));
                    });
                }
                Err(error) => done(reader, Err(error)),
            }
        });
    }

    /// The row of the feed that shows journal line `seq` of `session`:
    /// see [`Folder::row_of_line`].
    ///
    /// It returns at once. The follow task of the session computes the
    /// answer from its transcript and calls `done` on a runtime thread,
    /// never on the caller's, with `Err` when the session is not open or
    /// the follow ended. The answer is as old as the moment the follow task
    /// ran it.
    pub fn row_of_line(
        &self,
        session: &SessionKey,
        seq: u64,
        done: impl FnOnce(Result<Option<RowId>, RequestError>) + Send + 'static,
    ) {
        self.ask(session, move |folder| folder.row_of_line(seq), done);
    }

    /// The path of the file that holds `session`'s journal on its
    /// machine, for the details panel's "Started" line. `done` runs on a
    /// runtime thread. A session that runs in a pod has its journal on
    /// the server all the same; the old viewer shows a notice instead,
    /// which the application decides from `SessionFacts::pod_workspace`.
    pub fn journal_path(
        &self,
        session: &SessionKey,
        done: impl FnOnce(Result<String, RequestError>) + Send + 'static,
    ) {
        let future = self.inner.source.journal_path(session.clone());
        self.inner.handle.spawn(async move { done(future.await) });
    }

    /// Where a fork from the message one of whose rows is `row` cuts
    /// `session` (see [`Folder::fork_point`]). It answers as
    /// [`Hub::row_of_line`] does: at once, `done` on a runtime thread.
    pub fn fork_point(
        &self,
        session: &SessionKey,
        row: RowId,
        done: impl FnOnce(Result<u64, RequestError>) + Send + 'static,
    ) {
        self.ask(session, move |folder| folder.fork_point(row), done);
    }

    /// Starts watching the call index of `session`, which must be open:
    /// the first watcher makes its follow build the index once from the
    /// transcript, on the runtime (never on the caller's thread), and
    /// publish it with the next snapshot (`calls_watched`); the follow
    /// keeps it as calls are folded. `None` when the session is not open.
    /// Dropping the returned guard leaves; the last to leave drops the
    /// index and the follow stops recording.
    pub fn watch_calls(&self, session: &SessionKey) -> Option<CallsWatch> {
        let mut follows = self.inner.follows.lock();
        let entry = follows
            .by_key
            .get_mut(session)
            .filter(|entry| entry.opened > 0)?;
        entry.watchers += 1;
        if entry.watchers == 1 {
            let _ = entry.locals.send(Local::WatchCalls(true));
        }
        Some(CallsWatch {
            inner: Arc::downgrade(&self.inner),
            session: session.clone(),
            incarnation: entry.incarnation,
        })
    }

    /// The rows of the calls `calls` of `session`'s summary name (see
    /// [`Call::at`](crate::summary::Call::at)): the details panel reads a
    /// call's hint from its row only when it shows the call, so the
    /// summary makes no text. Each is found in O(1); `None` marks a call
    /// the feed shows by another row. It follows [`Hub::row_of_line`]:
    /// it returns at once and `done` runs on the runtime.
    pub fn call_rows(
        &self,
        session: &SessionKey,
        calls: Vec<CallAt>,
        done: impl FnOnce(Result<Vec<Option<Row>>, RequestError>) + Send + 'static,
    ) {
        self.ask(session, move |folder| folder.call_rows(&calls), done);
    }

    /// The command of a shell call and its recorded output as the product
    /// copies them (**Copy transcript**, **Copy original result**, **Copy
    /// original arguments**), whole where the rows cut: see
    /// [`ShellTranscript`]. `tool_row` is the `Tool` row of the call, also
    /// one under **Original observations**. The call and its answer follow
    /// [`Hub::row_of_line`]: it returns at once and `done` runs on the
    /// runtime.
    pub fn shell_transcript(
        &self,
        session: &SessionKey,
        tool_row: RowId,
        done: impl FnOnce(Result<ShellTranscript, RequestError>) + Send + 'static,
    ) {
        self.ask(
            session,
            move |folder| folder.shell_transcript(tool_row),
            done,
        );
    }

    /// Runs `query` in the follow task of `session` and gives its answer
    /// to `done`, both on the runtime.
    fn ask<T: Send + 'static>(
        &self,
        session: &SessionKey,
        query: impl FnOnce(&Folder) -> Result<T, RequestError> + Send + 'static,
        done: impl FnOnce(Result<T, RequestError>) + Send + 'static,
    ) {
        ask_in(&self.inner, session, query, done);
    }

    /// Watches the changes of `session` and of its direct subagent
    /// sessions: the files they changed, grouped and sorted on the
    /// runtime and published in the watch's slot, which wakes the UI when
    /// watched. It returns at once; the watch follows the session and its
    /// children itself (the session need not be open) and asks their
    /// follows to keep their edits. The follows' net diffs and steps are
    /// asked through the watch. Dropping it stops all of that.
    pub fn watch_changes(&self, session: &SessionKey) -> crate::changes::ChangesWatch {
        crate::changes::ChangesWatch::start(
            ChangesHub {
                inner: Arc::downgrade(&self.inner),
            },
            &self.inner.tasks,
            &self.inner.handle,
            &self.inner.wakes,
            self.inner.cancel.child_token(),
            session,
        )
    }

    /// Watches the timeline of `session`: its spans placed in rows on the
    /// runtime and published in the watch's slot, which wakes the UI when
    /// watched. It returns at once; the watch follows the session itself
    /// (the session need not be open) and asks its follow to keep its
    /// spans, and with "Subagent details" on, the children's too.
    /// Dropping it stops all of that.
    pub fn watch_timeline(&self, session: &SessionKey) -> crate::timeline::TimelineWatch {
        self.timeline_watch(session, true)
    }

    /// Creates a watch with no owned follows until `set_active(true)`.
    pub fn watch_timeline_paused(&self, session: &SessionKey) -> crate::timeline::TimelineWatch {
        self.timeline_watch(session, false)
    }

    fn timeline_watch(&self, session: &SessionKey, active: bool) -> crate::timeline::TimelineWatch {
        crate::timeline::TimelineWatch::start(
            TimelineHub {
                inner: Arc::downgrade(&self.inner),
            },
            &self.inner.tasks,
            &self.inner.handle,
            &self.inner.wakes,
            self.inner.cancel.child_token(),
            session,
            active,
        )
    }

    /// Drops the outcome of command `id` of `session` from
    /// [`Hub::requests`], once the UI has acted on it. It never waits; a
    /// command that still waits keeps its `Pending` outcome.
    pub fn acknowledge(&self, session: &SessionKey, id: RequestId) {
        let _ = self
            .inner
            .notes
            .send(Note::Acknowledged(session.clone(), id));
    }

    /// Releases one open of `session`. When none is left the follow
    /// stays alive among the newest `retain_closed` closed ones; older
    /// ones are cancelled. The children the session showed are released
    /// when its last open is.
    pub fn close(&self, session: &SessionKey) {
        close_session(&self.inner, session);
    }

    /// Hands a snapshot the UI is done with to the runtime, which frees
    /// it. This allocates nothing, does not wait, and wakes the runtime
    /// at once. At most [`RETIRE_BACKLOG`] handles wait in the queue;
    /// when that many do (the runtime has taken none of them), the
    /// caller releases this one, the only case it pays.
    pub fn retire(&self, old: impl Into<Retired>) {
        retire(&self.inner, old.into());
    }

    /// Cancels everything and waits for the tasks to end, at most
    /// `shutdown_grace`. Tasks still running then (a source that ignores
    /// its cancellation) are dropped with the runtime.
    pub fn shutdown(mut self) {
        self.inner.cancel.cancel();
        self.inner.tasks.close();
        if let Some(runtime) = self.runtime.take() {
            let grace = self.inner.config.shutdown_grace;
            let tasks = &self.inner.tasks;
            let _ = runtime.block_on(async { tokio::time::timeout(grace, tasks.wait()).await });
            runtime.shutdown_timeout(Duration::from_secs(1));
        }
    }
}

fn retire(inner: &Inner, old: Retired) {
    let rejected = {
        let mut items = inner.garbage.items.lock();
        if items.len() < RETIRE_BACKLOG {
            items.push(old);
            #[cfg(feature = "probe")]
            inner
                .garbage
                .stats
                .peak
                .fetch_max(items.len(), Ordering::Relaxed);
            None
        } else {
            Some(old)
        }
    };
    #[cfg(feature = "probe")]
    if rejected.is_some() {
        inner
            .garbage
            .stats
            .caller_frees
            .fetch_add(1, Ordering::Relaxed);
    }
    drop(rejected);
    inner.garbage.wake.notify_one();
}

#[derive(Clone, Copy)]
enum FileClass {
    Interactive,
    Background,
}

/// How long one attempt at a host listing may take, with its wait here.
const DIRECTORY_DEADLINE: Duration = Duration::from_secs(3);
/// How long a saturated server is asked again for the same listing.
const DIRECTORY_BUSY_LIMIT: Duration = Duration::from_secs(30);

/// Asks for a host listing. Each attempt is bound to the route it started
/// on, so that a deadline cannot outlive that route. Only a server whose
/// readers are all taken is asked again: its refusal has no wake.
async fn host_directories(
    source: &dyn Source,
    permits: &tokio::sync::Semaphore,
    machine: &Arc<str>,
    path: &str,
    retry_busy: bool,
) -> crate::HostDirectoryReply {
    use crate::{DirectoryError, DirectoryFailure::Transient, HostDirectoryReply};
    let give_up = tokio::time::Instant::now() + DIRECTORY_BUSY_LIMIT;
    let mut wait = Duration::from_millis(100);
    loop {
        let started = source.directory_route(machine);
        let attempt = tokio::time::timeout(DIRECTORY_DEADLINE, async {
            let _permit = permits
                .acquire()
                .await
                .map_err(|_| RequestError::new("directory browsing is unavailable"))?;
            source
                .host_directories(Arc::clone(machine), path.to_owned())
                .await
        })
        .await;
        let unscoped = |error| HostDirectoryReply {
            listing: Err(DirectoryError::new(Transient, error)),
            route: started,
        };
        let reply = match attempt {
            Ok(Ok(reply)) => reply,
            Ok(Err(error)) => unscoped(error),
            Err(_) => unscoped(RequestError::new("directory listing timed out")),
        };
        let busy = matches!(
            &reply.listing,
            Err(error) if error.kind == crate::DirectoryFailure::Busy
        );
        if !busy || !retry_busy || tokio::time::Instant::now() + wait > give_up {
            return reply;
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(Duration::from_secs(1));
    }
}

/// Bounds running and queued requests without letting background work crowd out edits.
fn run_files<T: Send + 'static, E: From<RequestError> + Send + 'static>(
    inner: &Arc<Inner>,
    class: FileClass,
    future: BoxFuture<'static, Result<T, E>>,
    done: impl FnOnce(Result<Arc<T>, E>) + Send + 'static,
) {
    run_file(inner, class, None, future, move |answer| {
        done(answer.map(Arc::new));
    });
}

fn run_file<T: Send + 'static, E: From<RequestError> + Send + 'static>(
    inner: &Arc<Inner>,
    class: FileClass,
    cancel: Option<CancellationToken>,
    future: BoxFuture<'static, Result<T, E>>,
    done: impl FnOnce(Result<T, E>) + Send + 'static,
) {
    let background = matches!(class, FileClass::Background);
    let admission = (|| {
        let background_credit = background
            .then(|| Arc::clone(&inner.background_file_admission).try_acquire_owned())
            .transpose()?;
        Ok::<_, tokio::sync::TryAcquireError>((
            background_credit,
            Arc::clone(&inner.file_admission).try_acquire_owned()?,
        ))
    })();
    let Ok(admission) = admission else {
        inner.handle.spawn(async move {
            done(Err(RequestError::new("too many file requests").into()));
        });
        return;
    };
    let inner = Arc::clone(inner);
    inner.clone().handle.spawn(async move {
        let acquire = async {
            // Background waiters must not hold a shared slot while waiting for their own.
            let background_slot = if background {
                Some(inner.background_files.acquire().await)
            } else {
                None
            };
            (background_slot, inner.files.acquire().await)
        };
        let slots = if let Some(cancel) = &cancel {
            tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                slots = acquire => slots,
            }
        } else {
            acquire.await
        };
        // A started HEAD can still occupy a server blocking slot after HTTP
        // cancellation. Keep counting it until its bounded request finishes.
        let answer = future.await;
        drop((slots, admission));
        if !cancel.is_some_and(|cancel| cancel.is_cancelled()) {
            done(answer);
        }
    });
}

/// A cloneable handle to the file requests of a [`Hub`]: it keeps the
/// hub's runtime and bound but not the hub. After [`Hub::shutdown`] its
/// requests are never answered.
#[derive(Clone)]
pub struct FileRequests {
    inner: Arc<Inner>,
}

impl FileRequests {
    /// As [`Hub::read_file`].
    pub fn read_file(
        &self,
        session: &SessionKey,
        path: &str,
        done: impl FnOnce(Result<Arc<FileContent>, FileReadError>) + Send + 'static,
    ) {
        let future = self
            .inner
            .source
            .read_file(session.clone(), path.to_owned());
        run_files(&self.inner, FileClass::Interactive, future, done);
    }

    /// Reads text on the interactive lane without waiting for deferred HEAD.
    pub fn open_file(
        &self,
        session: &SessionKey,
        path: &str,
        done: impl FnOnce(crate::OpenFile) + Send + 'static,
    ) {
        let future = self
            .inner
            .source
            .open_file(session.clone(), path.to_owned());
        run_file(&self.inner, FileClass::Interactive, None, future, done);
    }

    /// Opens an ordinary file without retargeting to another machine registration.
    pub fn open_file_routed(
        &self,
        session: &SessionKey,
        path: &str,
        route: crate::DirectoryRoute,
        done: impl FnOnce(crate::OpenFile) + Send + 'static,
    ) {
        let future = self
            .inner
            .source
            .open_file_routed(session.clone(), path.to_owned(), route);
        run_file(&self.inner, FileClass::Interactive, None, future, done);
    }

    /// Follows the saved file through the existing route. Only changed state wakes Desk.
    pub fn watch_file(
        &self,
        session: SessionKey,
        path: String,
        version: String,
        route: Option<crate::FolderRoute>,
    ) -> crate::file::FileWatch {
        self.watch_file_with_baseline(session, path, version, route, None)
    }

    /// Follows a file, comparing its first changed text to a confirmed baseline.
    /// The predicate runs on a blocking worker, never on the caller's thread.
    pub fn watch_file_with_baseline(
        &self,
        session: SessionKey,
        path: String,
        version: String,
        route: Option<crate::FolderRoute>,
        baseline: Option<crate::FileBaseline>,
    ) -> crate::file::FileWatch {
        let cancel = self.inner.cancel.child_token();
        let slot = Slot::new(Arc::default(), &self.inner.wakes);
        slot.watch(true);
        self.inner.tasks.spawn_on(
            crate::file::follow_file(
                self.clone(),
                session,
                path,
                (version, baseline),
                route,
                slot.clone(),
                cancel.clone(),
            ),
            &self.inner.handle,
        );
        crate::file::FileWatch::new(slot, self.clone(), cancel)
    }

    pub(crate) fn retire_watch(&self, slot: Slot<crate::FileWatchState>) {
        retire(&self.inner, Retired::FileSlot(slot));
    }

    pub(crate) fn check_file(
        &self,
        session: &SessionKey,
        path: &str,
        version: &str,
        route: Option<crate::FolderRoute>,
        cancel: CancellationToken,
        done: impl FnOnce(Result<crate::file::FileCheck, FileReadError>) + Send + 'static,
    ) {
        let Some(future) = self.inner.source.check_file(
            session.clone(),
            path.to_owned(),
            version.to_owned(),
            route,
        ) else {
            return;
        };
        run_file(
            &self.inner,
            FileClass::Background,
            Some(cancel),
            future,
            done,
        );
    }

    /// Uses background admission. A retired load does not start queued Git work.
    pub fn file_head(
        &self,
        head: crate::DeferredHead,
        cancel: CancellationToken,
        done: impl FnOnce(String) + Send + 'static,
    ) {
        run_file(
            &self.inner,
            FileClass::Background,
            Some(cancel),
            Box::pin(async move { Ok::<_, RequestError>(head.await) }),
            move |answer| {
                if let Ok(Some(head)) = answer {
                    done(head);
                }
            },
        );
    }

    /// As [`Hub::save_file`].
    pub fn save_file(
        &self,
        session: &SessionKey,
        file: FileContent,
        done: impl FnOnce(Result<Arc<FileContent>, SaveError>) + Send + 'static,
    ) {
        let future = self.inner.source.save_file(session.clone(), file);
        run_files(&self.inner, FileClass::Interactive, future, done);
    }

    /// As [`Hub::request`] with [`Command::Claim`]: the outcome is read
    /// from [`Hub::requests`] by the returned id, and acknowledged with
    /// [`Hub::acknowledge`] once acted on.
    pub fn claim(&self, session: &SessionKey) -> RequestId {
        request_in(&self.inner, session, Command::Claim, None)
    }
}

/// Loads blobs for any thread; see [`Hub::blobs`].
#[derive(Clone)]
pub struct Blobs {
    inner: Arc<Inner>,
}

impl Blobs {
    /// Like [`Hub::blob`].
    pub fn load(
        &self,
        session: &SessionKey,
        reference: &str,
        done: impl FnOnce(Result<Arc<[u8]>, RequestError>) + Send + 'static,
    ) {
        self.load_until(session, reference, CancellationToken::new(), done);
    }

    /// Drops an unfinished blob read and its callback when cancelled.
    pub fn load_until(
        &self,
        session: &SessionKey,
        reference: &str,
        cancel: CancellationToken,
        done: impl FnOnce(Result<Arc<[u8]>, RequestError>) + Send + 'static,
    ) {
        let inner = &self.inner;
        let shutdown = inner.cancel.clone();
        let load = inner.source.blob(session.clone(), Arc::from(reference));
        inner.tasks.spawn_on(
            async move {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => {},
                    () = shutdown.cancelled() => {},
                    answer = load => done(answer),
                }
            },
            &inner.handle,
        );
    }
}

/// Loads document images from any thread with the hub's current source.
#[derive(Clone)]
pub struct DocumentImages {
    inner: Arc<Inner>,
}

impl DocumentImages {
    /// Starts a bounded read and calls `done` with the encoded raster
    /// bytes or error on a runtime thread. The callback must not block.
    /// A busy read fails without waiting for a slot. Cancellation drops
    /// an unfinished callback.
    pub fn load(
        &self,
        request: DocumentImageRequest,
        cancel: CancellationToken,
        done: impl FnOnce(Result<Arc<[u8]>, RequestError>) + Send + 'static,
    ) {
        self.load_inner(request, None, false, cancel, done);
    }

    /// Like `load`, but does not rebind a queued read to a new registration.
    pub fn try_load_on(
        &self,
        request: DocumentImageRequest,
        route: Option<crate::DirectoryRoute>,
        cancel: CancellationToken,
        done: impl FnOnce(Result<Arc<[u8]>, RequestError>) + Send + 'static,
    ) {
        self.load_inner(request, route, false, cancel, done);
    }

    /// A feed already bounds its pending reads and cancels out-of-view work.
    /// Let those reads wait for capacity without rebinding to another route.
    pub fn load_on(
        &self,
        request: DocumentImageRequest,
        route: Option<crate::DirectoryRoute>,
        cancel: CancellationToken,
        done: impl FnOnce(Result<Arc<[u8]>, RequestError>) + Send + 'static,
    ) {
        self.load_inner(request, route, true, cancel, done);
    }

    fn load_inner(
        &self,
        request: DocumentImageRequest,
        route: Option<crate::DirectoryRoute>,
        wait: bool,
        cancel: CancellationToken,
        done: impl FnOnce(Result<Arc<[u8]>, RequestError>) + Send + 'static,
    ) {
        let inner = Arc::clone(&self.inner);
        self.inner.tasks.spawn_on(
            async move {
                if cancel.is_cancelled() || inner.cancel.is_cancelled() {
                    return;
                }
                let permit = if wait {
                    tokio::select! {
                        biased;
                        () = cancel.cancelled() => return,
                        () = inner.cancel.cancelled() => return,
                        permit = inner.document_images.acquire() => permit.ok(),
                    }
                } else {
                    inner.document_images.try_acquire().ok()
                };
                let Some(permit) = permit else {
                    done(Err(RequestError::new(
                        "Too many images are loading. Try again",
                    )));
                    return;
                };
                let load = inner.source.document_image_on(request, route);
                let answer = tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    () = inner.cancel.cancelled() => return,
                    answer = load => answer,
                };
                drop(permit);
                done(answer);
            },
            &self.inner.handle,
        );
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        // a hub dropped without `shutdown` still stops its tasks.
        self.inner.cancel.cancel();
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// The callback of a question, which runs once on the runtime: with the
/// answer, or with an error when the question is dropped unanswered.
type Done<T> = Box<dyn FnOnce(Result<T, RequestError>) + Send>;

struct Reply<T: Send + 'static> {
    done: Option<Done<T>>,
    handle: Handle,
}

impl<T: Send + 'static> Reply<T> {
    fn finish(mut self, answer: Result<T, RequestError>) {
        if let Some(done) = self.done.take() {
            done(answer);
        }
    }
}

impl<T: Send + 'static> Drop for Reply<T> {
    fn drop(&mut self) {
        if let Some(done) = self.done.take() {
            self.handle.spawn(async move {
                done(Err(RequestError::new("the follow ended")));
            });
        }
    }
}

/// Whether a discard of `input` may be sent for the session `snap` shows.
fn discardable(snap: &SessionSnap, input: &str) -> Result<(), &'static str> {
    if snap.closed {
        return Err("this session is closed");
    }
    match snap.pending.iter().find(|p| *p.id == *input) {
        Some(p) if p.removing => Err("that input is already being removed"),
        Some(p) if p.recorded => Ok(()),
        _ => Err("that input is not recorded"),
    }
}

/// What a follow takes from the hub to follow the children it inlines.
#[derive(Clone)]
pub(crate) struct ChildHandle {
    inner: std::sync::Weak<Inner>,
}

impl ChildHandle {
    /// A handle to no hub, for a follow that runs alone.
    pub(crate) fn none() -> Self {
        Self {
            inner: std::sync::Weak::new(),
        }
    }

    /// Follows `key`, as [`Hub::open`] does.
    pub(crate) fn open(&self, key: &SessionKey) -> Option<Slot<SessionSnap>> {
        Some(open_session(&self.inner.upgrade()?, key.clone()))
    }

    /// Releases one follow of `key`, as [`Hub::close`] does.
    pub(crate) fn close(&self, key: &SessionKey) {
        if let Some(inner) = self.inner.upgrade() {
            close_session(&inner, key);
        }
    }

    /// [`Hub::inline_child`] inside the child `session`.
    pub(crate) fn inline(&self, session: &SessionKey, call: RowId, open: bool) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let locals = inner
            .follows
            .lock()
            .by_key
            .get(session)
            .map(|entry| entry.locals.clone());
        if let Some(locals) = locals {
            let _ = locals.send(Local::Inline { call, open });
        }
    }

    /// Runs `task` under the hub's tracker.
    pub(crate) fn spawn(&self, task: impl std::future::Future<Output = ()> + Send + 'static) {
        if let Some(inner) = self.inner.upgrade() {
            inner.tasks.spawn_on(task, &inner.handle);
        }
    }
}

/// [`Hub::ask`], also for a changes watch: runs `query` in the follow
/// task of `session` and gives its answer to `done`, both on the runtime.
fn ask_in<T: Send + 'static>(
    inner: &Arc<Inner>,
    session: &SessionKey,
    query: impl FnOnce(&Folder) -> Result<T, RequestError> + Send + 'static,
    done: impl FnOnce(Result<T, RequestError>) + Send + 'static,
) {
    let locals = inner
        .follows
        .lock()
        .by_key
        .get(session)
        .filter(|entry| entry.opened > 0)
        .map(|entry| entry.locals.clone());
    let Some(locals) = locals else {
        inner.handle.spawn(async move {
            done(Err(RequestError::new("the session is not open")));
        });
        return;
    };
    let reply = Reply {
        done: Some(Box::new(done)),
        handle: inner.handle.clone(),
    };
    // a question the follow never runs (it ended, or the channel was
    // closed) is dropped, and the reply answers `Err` from the runtime.
    let _ = locals.send(Local::Ask(Box::new(move |folder| {
        reply.finish(query(folder));
    })));
}

/// What a changes watch's task takes from the hub: the follows of the
/// sessions whose edits it lists, their questions, and the server's
/// changes under the bound of the file requests. It holds the hub
/// weakly, so a task that outlives the hub does nothing.
#[derive(Clone)]
pub(crate) struct ChangesHub {
    inner: std::sync::Weak<Inner>,
}

impl ChangesHub {
    /// Follows `key`, as [`Hub::open`] does, and watches its edits.
    pub(crate) fn open_watched(&self, key: &SessionKey) -> Option<Slot<SessionSnap>> {
        let inner = self.inner.upgrade()?;
        let slot = open_session(&inner, key.clone());
        let mut follows = inner.follows.lock();
        if let Some(entry) = follows.by_key.get_mut(key) {
            entry.edit_watchers += 1;
            if entry.edit_watchers == 1 {
                let _ = entry.locals.send(Local::WatchEdits(true));
            }
        }
        Some(slot)
    }

    /// Stops watching the edits of `key` and releases its follow: the
    /// undoing of [`ChangesHub::open_watched`].
    pub(crate) fn close_watched(&self, key: &SessionKey) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        {
            let mut follows = inner.follows.lock();
            if let Some(entry) = follows.by_key.get_mut(key)
                && entry.edit_watchers > 0
            {
                entry.edit_watchers -= 1;
                if entry.edit_watchers == 0 {
                    let _ = entry.locals.send(Local::WatchEdits(false));
                }
            }
        }
        close_session(&inner, key);
    }

    /// The changes `key`'s server reports now, under the bound of the
    /// file requests: the server reads every file the session changed.
    pub(crate) fn changes(
        &self,
        key: &SessionKey,
        done: impl FnOnce(Result<Arc<Vec<ev_protocol::FileChange>>, RequestError>) + Send + 'static,
    ) {
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let future = inner.source.changes(key.clone());
        run_files(&inner, FileClass::Background, future, done);
    }

    /// [`Hub::ask`] of `key`'s follow.
    pub(crate) fn ask<T: Send + 'static>(
        &self,
        key: &SessionKey,
        query: impl FnOnce(&Folder) -> Result<T, RequestError> + Send + 'static,
        done: impl FnOnce(Result<T, RequestError>) + Send + 'static,
    ) {
        if let Some(inner) = self.inner.upgrade() {
            ask_in(&inner, key, query, done);
        }
    }
}

/// [`Hub::open`], also for the follows a follow holds for its children.
fn open_session(inner: &Arc<Inner>, session: SessionKey) -> Slot<SessionSnap> {
    let mut follows = inner.follows.lock();
    if let Some(entry) = follows.by_key.get_mut(&session) {
        entry.opened += 1;
        let slot = entry.slot.clone();
        // an open follow is not closed.
        follows.closed.retain(|key| *key != session);
        return slot;
    }
    let slot = Slot::new(
        Arc::new(SessionSnap::connecting(Arc::clone(&session.id))),
        &inner.wakes,
    );
    let cancel = inner.cancel.child_token();
    let (tx, rx) = mpsc::channel(CHANNEL);
    let (locals, local_rx) = mpsc::unbounded_channel();
    let (timeline_controls, timeline_rx) = mpsc::unbounded_channel();
    inner.tasks.spawn_on(
        supervise(
            Arc::clone(&inner.source),
            session.clone(),
            cancel.clone(),
            tx,
        ),
        &inner.handle,
    );
    inner.tasks.spawn_on(
        session::follow_counting(
            Folder::for_session(&session, Arc::clone(&inner.config.client)),
            rx,
            (locals.clone(), local_rx),
            slot.clone(),
            cancel.clone(),
            session::FollowEnv {
                timeline_controls: timeline_rx,
                #[cfg(feature = "probe")]
                replay_gate: crate::timeline::control::held_replay(&session.id),
                interval: inner.config.publish_interval,
                #[cfg(feature = "probe")]
                yields: Arc::clone(&inner.yields),
                children: ChildHandle {
                    inner: Arc::downgrade(inner),
                },
            },
        ),
        &inner.handle,
    );
    follows.by_key.insert(
        session,
        Entry {
            slot: slot.clone(),
            cancel,
            queue: None,
            start_route: None,
            locals,
            voice_captions: CancellationToken::new(),
            opened: 1,
            watchers: 0,
            edit_watchers: 0,
            timeline_watchers: 0,
            timeline_revision: 0,
            timeline_controls,
            incarnation: inner.next_incarnation.fetch_add(1, Ordering::Relaxed),
        },
    );
    slot
}

/// [`Hub::close`], also for the follows a follow holds for its children.
fn close_session(inner: &Inner, session: &SessionKey) {
    close_session_incarnation(inner, session, None);
}

fn close_session_incarnation(inner: &Inner, session: &SessionKey, incarnation: Option<u64>) {
    let mut follows = inner.follows.lock();
    let Some(entry) = follows.by_key.get_mut(session) else {
        return;
    };
    if incarnation.is_some_and(|expected| expected != entry.incarnation) {
        return;
    }
    if entry.opened == 0 {
        return;
    }
    entry.opened -= 1;
    if entry.opened > 0 {
        return;
    }
    // nobody shows this session: neither do its children.
    let _ = entry.locals.send(Local::Release);
    follows.closed.push_back(session.clone());
    while follows.closed.len() > inner.config.retain_closed {
        let Some(oldest) = follows.closed.pop_front() else {
            break;
        };
        if let Some(entry) = follows.by_key.remove(&oldest) {
            entry.cancel.cancel();
        }
    }
}

/// Frees retired snapshots on the runtime. Cancelling ends it after one
/// last pass, so a shutdown leaves none for the thread that drops the hub.
async fn garbage_task(inner: Arc<Inner>) {
    let mut spare = Vec::with_capacity(RETIRE_BACKLOG);
    loop {
        let cancelled = tokio::select! {
            () = inner.cancel.cancelled() => true,
            () = inner.garbage.wake.notified() => false,
        };
        #[cfg(feature = "probe")]
        let (cancelled, _turn) = if cancelled {
            (true, None)
        } else {
            tokio::select! {
                biased;
                () = inner.cancel.cancelled() => (true, None),
                permit = inner.garbage.stats.gate.acquire() => (false, Some(permit)),
            }
        };
        std::mem::swap(&mut *inner.garbage.items.lock(), &mut spare);
        #[cfg(feature = "probe")]
        if !spare.is_empty() {
            let gate = inner.garbage.stats.after_take.lock().take();
            if let Some(gate) = gate {
                gate.entered.store(true, Ordering::Release);
                gate.reached.notify_waiters();
                tokio::select! {
                    biased;
                    () = inner.cancel.cancelled() => {},
                    _ = gate.proceed.acquire() => {},
                }
            }
        }
        #[cfg(feature = "probe")]
        let freed = spare.len() as u64;
        spare.clear();
        #[cfg(feature = "probe")]
        inner
            .garbage
            .stats
            .runtime_frees
            .fetch_add(freed, Ordering::Release);
        #[cfg(feature = "probe")]
        inner.garbage.stats.progress.notify_waiters();
        if cancelled {
            return;
        }
    }
}

/// What the UI asks of the directory task.
enum DirectoryControl {
    Expand(SessionKey, bool),
    Filter(Box<Filter>),
    Fold(SessionKey, bool),
}

/// Owns the directory: applies what the source reports and publishes at
/// the paced rate.
async fn directory_task(
    mut updates: Receiver<DirectoryUpdate>,
    mut control: UnboundedReceiver<DirectoryControl>,
    slot: Slot<DirectorySnap>,
    cancel: CancellationToken,
    interval: Duration,
) {
    let mut directory = Directory::new();
    let mut pace = Pace::new();
    let mut dirty = false;
    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            Some(ask) = control.recv() => {
                match ask {
                    DirectoryControl::Expand(parent, expanded) => {
                        directory.expand_children(&parent, expanded);
                    }
                    DirectoryControl::Fold(parent, folded) => {
                        directory.fold_children(&parent, folded);
                    }
                    DirectoryControl::Filter(filter) => directory.set_filter(*filter),
                }
                // the reader asked and waits for it.
                slot.publish(directory.snapshot());
                pace.published(Instant::now());
                dirty = false;
            }
            update = updates.recv() => {
                let Some(update) = update else {
                    if dirty {
                        slot.publish(directory.snapshot());
                    }
                    return;
                };
                // a listing and a machine's state are rare and matter, so
                // they show at once.
                let urgent = !matches!(update, DirectoryUpdate::Changes(_));
                match update {
                    DirectoryUpdate::Listing { machine, sessions } => {
                        directory.relist(&machine, &sessions);
                    }
                    DirectoryUpdate::Changes(changes) => directory.apply(&changes),
                    DirectoryUpdate::Machine { machine, status } => {
                        directory.machine(&machine, status);
                    }
                    DirectoryUpdate::Forget(machine) => directory.forget_machine(&machine),
                }
                dirty = true;
                let now = Instant::now();
                // a filtered view is built whole, so it follows at a
                // slower rate.
                let wait = if directory.filtering() {
                    interval.max(FILTERED_EVERY)
                } else {
                    interval
                };
                if pace.changed(now, wait, urgent) {
                    slot.publish(directory.snapshot());
                    pace.published(now);
                    dirty = false;
                }
            }
            () = pace.fired() => {
                if dirty {
                    slot.publish(directory.snapshot());
                    pace.published(Instant::now());
                    dirty = false;
                }
            }
        }
    }
}

fn request_in(
    inner: &Arc<Inner>,
    session: &SessionKey,
    command: Command,
    submit: Option<crate::SubmitBinding>,
) -> RequestId {
    let id = RequestId(inner.next_request.fetch_add(1, Ordering::Relaxed) + 1);
    let previous = command.is_input().then(|| submit.clone()).flatten();
    let refuse = |counted: bool, why: &str| {
        let _ = inner.notes.send(Note::Failed {
            session: session.clone(),
            id,
            error: previous.as_ref().map_or_else(
                || RequestError::new(why),
                |binding| binding.failed(RequestError::new(why)),
            ),
            counted,
        });
    };
    if command.input_takes_control()
        && submit
            .as_ref()
            .is_none_or(|binding| binding.incarnation().is_none())
    {
        refuse(
            false,
            "Taking control requires a bound session incarnation.",
        );
        return id;
    }
    if submit
        .as_ref()
        .is_some_and(|binding| binding.0.session != *session)
    {
        refuse(
            false,
            "The input belongs to a different session; nothing was sent.",
        );
        return id;
    }
    let mut follows = inner.follows.lock();
    let Some(entry) = follows.by_key.get_mut(session).filter(|e| e.opened > 0) else {
        drop(follows);
        refuse(false, "the session is not open");
        return id;
    };
    let cancel = entry.cancel.clone();
    let slot = entry.slot.clone();
    let locals = entry.locals.clone();
    if let Err(why) = stage_command(&command, &slot, &locals) {
        drop(follows);
        refuse(false, why);
        return id;
    }
    let route = entry.start_route.clone();
    let queue = entry.queue.get_or_insert_with(|| {
        let (queue, waiting) = mpsc::channel(request::QUEUE);
        inner.tasks.spawn_on(
            request::worker(
                session.clone(),
                Arc::clone(&inner.source),
                slot.clone(),
                waiting,
                cancel,
                inner.notes.clone(),
                locals.clone(),
            ),
            &inner.handle,
        );
        queue
    });
    // counted first, so the publisher never sees an outcome before it.
    let _ = inner.notes.send(Note::Queued(session.clone(), id));
    let sent = queue.try_send(Queued {
        id,
        command,
        route,
        submit,
    });
    drop(follows);
    if let Err(error) = sent {
        // the follow shows no input that never left.
        let undone = match &error {
            mpsc::error::TrySendError::Full(q) | mpsc::error::TrySendError::Closed(q) => {
                request::undo(&q.command)
            }
        };
        if let Some(local) = undone {
            let _ = locals.send(local);
        }
        refuse(
            true,
            match error {
                mpsc::error::TrySendError::Full(_) => "too many commands are waiting",
                mpsc::error::TrySendError::Closed(_) => "the session was closed",
            },
        );
    }
    id
}

/// Reflect a command locally before it enters the request queue.
fn stage_command(
    command: &Command,
    slot: &Slot<SessionSnap>,
    locals: &UnboundedSender<Local>,
) -> Result<(), &'static str> {
    match command {
        Command::Submit {
            id,
            text,
            mode,
            attachments,
            ..
        } => {
            // an input of images only shows their count
            let text = if attachments.is_empty() {
                text.clone()
            } else {
                shown_text(text, attachments.len())
            };
            let _ = locals.send(Local::Sent {
                id: id.clone(),
                text,
                mode: *mode,
            });
        }
        Command::PlanQueue {
            id,
            text,
            attachments,
            ..
        } => {
            let _ = locals.send(Local::Sent {
                id: id.clone(),
                text: shown_text(text, attachments.len()),
                mode: SubmitMode::Queue,
            });
        }
        Command::Steer {
            id,
            text,
            attachments,
            ..
        } => {
            let _ = locals.send(Local::Sent {
                id: id.clone(),
                text: shown_text(text, attachments.len()),
                mode: SubmitMode::Steer,
            });
        }
        Command::ImplementPlan { id, .. } => {
            let _ = locals.send(Local::Sent {
                id: id.clone(),
                text: ev_protocol::IMPLEMENT_PLAN_TEXT.into(),
                mode: SubmitMode::Steer,
            });
        }
        Command::Discard { input } => {
            discardable(&slot.load(), input)?;
            let _ = locals.send(Local::Removing(input.clone()));
        }
        _ => {}
    }
    Ok(())
}

/// What a pending row says of an input: its text, or its images' count
/// when it has none.
fn shown_text(text: &str, images: usize) -> String {
    if text.is_empty() {
        format!("{images} image{}", if images == 1 { "" } else { "s" })
    } else {
        text.to_owned()
    }
}

fn list(answer: MemoryAnswer) -> Result<Arc<MemoryList>, RequestError> {
    match answer {
        MemoryAnswer::List(list) => Ok(list),
        _ => Err(RequestError::new("the store answered something else")),
    }
}

fn fact(answer: MemoryAnswer) -> Result<Arc<Fact>, RequestError> {
    match answer {
        MemoryAnswer::Fact(fact) => Ok(fact),
        _ => Err(RequestError::new("the store answered something else")),
    }
}

fn holds_binding(inner: &Inner, binding: &crate::SubmitBinding) -> bool {
    let follows = inner.follows.lock();
    follows.by_key.get(&binding.0.session).is_some_and(|entry| {
        binding.incarnation().is_some()
            && binding.0.start_route == entry.start_route
            && binding.observed(&entry.slot.load())
    })
}

fn submit_binding_in(inner: &Inner, session: &SessionKey) -> crate::SubmitBinding {
    let follows = inner.follows.lock();
    let entry = follows.by_key.get(session);
    let snap = entry.map(|entry| entry.slot.load());
    crate::SubmitBinding(Arc::new(request::SubmitContext {
        session: session.clone(),
        incarnation: snap.as_ref().and_then(|snap| snap.incarnation.clone()),
        live: snap
            .as_ref()
            .is_some_and(|snap| snap.status == crate::Status::Live),
        origin: snap.as_ref().and_then(|snap| snap.follow_origin.clone()),
        start_route: entry.and_then(|entry| entry.start_route.clone()),
        may_be_accepted: std::sync::atomic::AtomicBool::new(false),
    }))
}

/// One upload, under the bound on how many run.
async fn upload_in(
    inner: &Arc<Inner>,
    session: SessionKey,
    image: Image,
    progress: Arc<dyn Fn(usize) + Send + Sync>,
    binding: crate::SubmitBinding,
) -> Result<Attachment, UploadError> {
    let name: Arc<str> = image.name.as_str().into();
    let Ok(_permit) = inner.uploads.acquire().await else {
        return Err(UploadError::Failed {
            name,
            reason: "the hub is shutting down".into(),
        });
    };
    inner.source.upload(session, image, progress, binding).await
}

/// The task of a memory watch: connect, deliver, connect again.
/// The loop of [`Hub::watch_memory`]: it streams the versions of
/// `machine`'s store and connects again after a delay, from the last
/// sequence it delivered. A memory panel's watch runs it too.
pub(crate) async fn follow_memory(
    source: Arc<dyn Source>,
    machine: Arc<str>,
    after: u64,
    on_event: Box<dyn FnMut(MemoryEvent) + Send>,
    cancel: CancellationToken,
) {
    let connection = Arc::new(crate::MemoryConnection::from_source(source, machine));
    follow_bound_memory(connection, after, on_event, cancel).await;
}

pub(crate) async fn follow_bound_memory(
    connection: Arc<crate::MemoryConnection>,
    mut after: u64,
    mut on_event: Box<dyn FnMut(MemoryEvent) + Send>,
    cancel: CancellationToken,
) {
    const MAX_DECODE_FAILURES: u8 = 3;
    let mut decode_failures = 0;
    let mut delay = WATCH_BACKOFF.0;
    loop {
        let checkpoint = after;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let stream = connection.watch(after, tx);
        tokio::pin!(stream);
        let mut ready = false;
        let mut deliver = |version: Version, after: &mut u64| {
            if version.seq == 0 {
                // the replay's end, or a keep-alive on a quiet stream.
                if !std::mem::replace(&mut ready, true) {
                    on_event(MemoryEvent::Ready);
                }
                return;
            }
            *after = (*after).max(version.seq);
            on_event(MemoryEvent::Version(Box::new(version)));
        };
        let ended = loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                version = rx.recv() => match version {
                    Some(version) => deliver(version, &mut after),
                    None => break stream.await,
                },
                ended = &mut stream => break ended,
            }
        };
        // what the stream sent before it ended is still in the channel.
        while let Ok(version) = rx.try_recv() {
            deliver(version, &mut after);
        }
        if after > checkpoint {
            delay = WATCH_BACKOFF.0;
            decode_failures = 0;
        }
        let why: Arc<str> = match ended {
            Ok(()) => "the memory watch ended".into(),
            Err(RequestError::MemoryWatchDecode(why)) => {
                decode_failures += 1;
                if decode_failures == MAX_DECODE_FAILURES {
                    on_event(MemoryEvent::Failed(why));
                    return;
                }
                why
            }
            Err(error) => error.to_string().into(),
        };
        on_event(MemoryEvent::Lost(why));
        tokio::select! {
            () = cancel.cancelled() => return,
            () = tokio::time::sleep(delay) => {}
        }
        delay = (delay * 2).min(WATCH_BACKOFF.1);
    }
}

/// Holds the report callback of a deletion: it ends in a report even when
/// the task that runs it does not (a panic drops it).
struct Ending<F: FnOnce(crate::DeleteReport)> {
    done: Option<F>,
}

impl<F: FnOnce(crate::DeleteReport)> Ending<F> {
    fn finish(mut self, report: crate::DeleteReport) {
        if let Some(done) = self.done.take() {
            done(report);
        }
    }
}

impl<F: FnOnce(crate::DeleteReport)> Drop for Ending<F> {
    fn drop(&mut self) {
        if let Some(done) = self.done.take() {
            done(crate::DeleteReport {
                removed: Vec::new(),
                failed: Vec::new(),
                kept: 0,
                unsent: Vec::new(),
                refused: Some(
                    "The deletion ended without a report; some sessions may have been deleted"
                        .into(),
                ),
            });
        }
    }
}

/// What a timeline watch's task takes from the hub: the follows of the
/// sessions whose spans it lays out. It holds the hub weakly, so a task
/// that outlives the hub does nothing.
#[derive(Clone)]
pub(crate) struct TimelineHub {
    inner: std::sync::Weak<Inner>,
}

impl TimelineHub {
    pub(crate) fn retire(&self, old: Retired) {
        if let Some(inner) = self.inner.upgrade() {
            retire(&inner, old);
        }
    }

    /// Each acquisition owns one ordinary open and one timeline demand.
    pub(crate) fn open_timeline(&self, key: &SessionKey) -> Option<TimelineLease> {
        let inner = self.inner.upgrade()?;
        let slot = open_session(&inner, key.clone());
        let mut follows = inner.follows.lock();
        let entry = follows.by_key.get_mut(key)?;
        entry.timeline_watchers += 1;
        entry.timeline_revision += 1;
        let revision = entry.timeline_revision;
        let (reply, activation) = oneshot::channel();
        let _ = entry.timeline_controls.send(TimelineControl::Acquire {
            lease: revision,
            revision,
            reply,
        });
        Some(TimelineLease {
            hub: self.clone(),
            key: key.clone(),
            incarnation: entry.incarnation,
            id: revision,
            slot,
            activation: Some(activation),
            acquired: None,
            live: true,
        })
    }

    fn release_timeline(
        &self,
        key: &SessionKey,
        incarnation: u64,
        id: u64,
    ) -> oneshot::Receiver<()> {
        let (reply, closed) = oneshot::channel();
        let Some(inner) = self.inner.upgrade() else {
            return closed;
        };
        {
            let mut follows = inner.follows.lock();
            let Some(entry) = follows
                .by_key
                .get_mut(key)
                .filter(|entry| entry.incarnation == incarnation)
            else {
                return closed;
            };
            debug_assert!(entry.timeline_watchers > 0);
            entry.timeline_watchers -= 1;
            entry.timeline_revision += 1;
            let _ = entry.timeline_controls.send(TimelineControl::Release {
                lease: id,
                revision: entry.timeline_revision,
                keep: entry.timeline_watchers > 0,
                reply,
            });
        }
        close_session_incarnation(&inner, key, Some(incarnation));
        closed
    }
}

/// An acquisition keeps its activation receiver until it is consumed or
/// closed before release. Drop balances the demand without waiting.
pub(crate) struct TimelineLease {
    hub: TimelineHub,
    pub(crate) key: SessionKey,
    incarnation: u64,
    id: u64,
    pub(crate) slot: Slot<SessionSnap>,
    pub(crate) activation: Option<oneshot::Receiver<Activation>>,
    pub(crate) acquired: Option<Activation>,
    live: bool,
}

impl TimelineLease {
    pub(crate) fn identity(&self) -> (u64, u64) {
        (self.incarnation, self.id)
    }
    pub(crate) fn qualifies(&self, snap: &SessionSnap) -> bool {
        self.acquired.is_some_and(|activation| {
            snap.generation >= activation.generation
                && snap.timeline.watched
                && snap.timeline_provenance.is_some_and(|provenance| {
                    provenance.fold_epoch == snap.reset_epoch
                        && provenance.control_revision >= activation.provenance.control_revision
                })
        })
    }

    pub(crate) fn release(mut self) -> oneshot::Receiver<()> {
        self.activation.take();
        self.live = false;
        self.hub
            .release_timeline(&self.key, self.incarnation, self.id)
    }
}

impl Drop for TimelineLease {
    fn drop(&mut self) {
        self.activation.take();
        if self.live {
            drop(
                self.hub
                    .release_timeline(&self.key, self.incarnation, self.id),
            );
        }
    }
}

#[cfg(test)]
#[path = "timeline/owner_tests.rs"]
mod timeline_owner_tests;

#[cfg(test)]
#[path = "timeline/visibility_tests.rs"]
mod timeline_visibility_tests;

#[cfg(test)]
#[path = "timeline/graph_watch_tests.rs"]
mod timeline_graph_tests;

#[cfg(test)]
#[path = "timeline/graph_retire_tests.rs"]
mod timeline_graph_retire_tests;

#[cfg(test)]
mod directory_tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::{DirectoryError, DirectoryFailure, HostDirectoryReply};

    struct Scripted {
        /// How many attempts are refused busy before one is answered.
        busy: usize,
        stuck: bool,
        asked: AtomicUsize,
        route: crate::DirectoryRoute,
    }

    impl Source for Scripted {
        fn follow(
            &self,
            _: SessionKey,
            _: u64,
            _: CancellationToken,
            _: tokio::sync::mpsc::Sender<crate::Batch>,
        ) -> crate::BoxFuture<'static, ()> {
            Box::pin(async {})
        }

        fn watch(
            &self,
            _: CancellationToken,
            _: tokio::sync::mpsc::Sender<crate::DirectoryUpdate>,
        ) -> crate::BoxFuture<'static, ()> {
            Box::pin(async {})
        }

        fn request(
            &self,
            _: SessionKey,
            _: crate::Command,
        ) -> crate::BoxFuture<'static, Result<(), RequestError>> {
            Box::pin(async { Ok(()) })
        }

        fn directory_route(&self, _: &str) -> Option<crate::DirectoryRoute> {
            Some(self.route.clone())
        }

        fn host_directories(
            &self,
            _: Arc<str>,
            path: String,
        ) -> crate::BoxFuture<'static, Result<HostDirectoryReply, RequestError>> {
            let at = self.asked.fetch_add(1, Ordering::SeqCst);
            let (busy, stuck) = (at < self.busy, self.stuck);
            Box::pin(async move {
                if stuck {
                    std::future::pending::<()>().await;
                }
                let listing = if busy {
                    Err(DirectoryError::new(
                        DirectoryFailure::Busy,
                        RequestError::new("busy"),
                    ))
                } else {
                    Ok(ev_protocol::HostDirectories {
                        names: vec![path],
                        truncated: false,
                    })
                };
                Ok(HostDirectoryReply {
                    listing,
                    route: None,
                })
            })
        }
    }

    fn scripted(busy: usize, stuck: bool) -> Scripted {
        let current = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let changed = tokio::sync::watch::channel(0).1;
        Scripted {
            busy,
            stuck,
            asked: AtomicUsize::new(0),
            route: crate::DirectoryRoute::new(current, changed),
        }
    }

    async fn ask(source: &Scripted, retry_busy: bool) -> HostDirectoryReply {
        let permits = tokio::sync::Semaphore::new(2);
        host_directories(source, &permits, &"alpha".into(), "~/last/", retry_busy).await
    }

    #[tokio::test(start_paused = true)]
    async fn a_saturated_server_is_asked_again_until_it_has_a_reader() {
        let source = scripted(6, false);
        let reply = ask(&source, true).await;
        assert_eq!(reply.listing.unwrap().names, ["~/last/"]);
        assert_eq!(source.asked.load(Ordering::SeqCst), 7);
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_that_stays_saturated_ends_as_busy() {
        let source = scripted(usize::MAX, false);
        let started = tokio::time::Instant::now();
        let reply = ask(&source, true).await;
        assert_eq!(reply.listing.unwrap_err().kind, DirectoryFailure::Busy);
        assert!(started.elapsed() <= DIRECTORY_BUSY_LIMIT);
        assert!(
            source.asked.load(Ordering::SeqCst) < 40,
            "backoff is bounded"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_guess_is_asked_once() {
        let source = scripted(1, false);
        let reply = ask(&source, false).await;
        assert_eq!(reply.listing.unwrap_err().kind, DirectoryFailure::Busy);
        assert_eq!(source.asked.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_deadline_keeps_the_route_it_started_on_and_asks_once() {
        let source = scripted(0, true);
        let reply = ask(&source, true).await;
        assert_eq!(reply.listing.unwrap_err().kind, DirectoryFailure::Transient);
        assert_eq!(reply.route, Some(source.route.clone()));
        assert_eq!(source.asked.load(Ordering::SeqCst), 1);
    }
}
