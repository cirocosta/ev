//! Where data comes from: the trait the hub reads sessions and the
//! directory through.
//!
//! Contract: a source streams batches into a bounded channel, so a slow
//! folder slows the source (back-pressure) and nothing queues without
//! bound. It runs until its `CancellationToken` fires and then returns
//! promptly. Reconnecting is the source's job: it reports `Lost` and
//! `Connected` and the folder follows. The production source over
//! `ev-client` and the synthetic `firehose` both implement it.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use ev_client::{Act, Create, Models, NotifySignal};
use ev_protocol::command::TitleEdit;
use ev_protocol::{Attachment, DirectoryListing, DirectoryStatus, Event, FileContent};
use tokio::sync::mpsc::Sender;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::archive_ops::{ArchiveError, ArchiveStep, DeleteError};
use crate::directory::{DirectoryUpdate, SessionKey};
use crate::request::{
    Command, ForkRequest, Forked, Image, MemoryAnswer, MemoryRequest, Refreshed, RequestError,
    UploadError,
};

/// A boxed future, so `Source` can be used as `Arc<dyn Source>`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The session and incarnation confirmed by a successful creation reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreatedSession {
    pub key: SessionKey,
    pub incarnation: Option<String>,
}

/// Why a folder listing failed, as far as a picker must tell them apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectoryFailure {
    /// The server's directory readers are all taken: ask again.
    Busy,
    /// The answer did not arrive. It says nothing about the folder.
    Transient,
    /// The server answered that it does not list this folder.
    Refused,
}

/// A failed folder listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectoryError {
    pub kind: DirectoryFailure,
    pub error: RequestError,
}

impl DirectoryError {
    pub fn new(kind: DirectoryFailure, error: RequestError) -> Self {
        Self { kind, error }
    }
}

/// A folder listing and, for a live endpoint, its registration lifetime.
pub struct HostDirectoryReply {
    pub listing: Result<ev_protocol::HostDirectories, DirectoryError>,
    pub route: Option<DirectoryRoute>,
}

impl From<ev_protocol::HostDirectories> for HostDirectoryReply {
    fn from(listing: ev_protocol::HostDirectories) -> Self {
        Self {
            listing: Ok(listing),
            route: None,
        }
    }
}

/// A lock-free guard against reusing folders after a route moves. It is the
/// registration's own stamp, so it and the Files listings agree.
#[derive(Clone, Debug)]
pub struct DirectoryRoute {
    current: Arc<AtomicBool>,
    /// A hint only: look at `current` after each wake.
    changed: tokio::sync::watch::Receiver<u64>,
}

impl DirectoryRoute {
    pub(crate) fn new(
        current: Arc<AtomicBool>,
        changed: tokio::sync::watch::Receiver<u64>,
    ) -> Self {
        Self { current, changed }
    }

    pub fn is_current(&self) -> bool {
        self.current.load(Ordering::Acquire)
    }

    /// Waits until another endpoint, or none, has the machine's name.
    pub async fn retired(mut self) {
        while self.is_current() && self.changed.changed().await.is_ok() {}
    }

    /// A route and the call that retires it, for a source that has no
    /// connection of its own.
    pub fn staged() -> (Self, impl Fn() + Send + Sync + 'static) {
        let current = Arc::new(AtomicBool::new(true));
        let (changed, receiver) = tokio::sync::watch::channel(0);
        let route = Self::new(Arc::clone(&current), receiver);
        (route, move || {
            current.store(false, Ordering::Release);
            changed.send_modify(|n| *n += 1);
        })
    }
}

pub(crate) const START_ROUTE_LOST: &str =
    "The original machine connection is no longer available; nothing was sent.";

impl PartialEq for DirectoryRoute {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.current, &other.current)
    }
}

/// A folder completion from a particular machine registration and endpoint.
/// It may wait in a UI mailbox after the source's network read has finished.
#[derive(Clone, Debug)]
pub struct FolderRead<T = Arc<DirectoryListing>> {
    pub(crate) answer: Result<T, RequestError>,
    pub(crate) current: Option<Arc<AtomicBool>>,
    pub(crate) dispatched_refresh: Option<u64>,
}

/// A pending Git baseline. It does no work until polled with a background permit.
pub type DeferredHead = BoxFuture<'static, Option<String>>;

/// Text and save version, with an optional separate baseline request.
pub type OpenFile = Result<(FileContent, Option<DeferredHead>), crate::FileReadError>;

/// The endpoint that supplied a listing, for reads that must not reroute.
#[derive(Clone, Debug)]
pub struct FolderRoute(pub(crate) Arc<AtomicBool>);

impl FolderRoute {
    /// Whether the registration is the one that supplied this listing.
    pub fn matches(&self, route: &DirectoryRoute) -> bool {
        Arc::ptr_eq(&self.0, &route.current) && route.is_current()
    }

    /// Whether this endpoint still owns the route that supplied a listing.
    pub fn is_current(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

impl<T: PartialEq> PartialEq for FolderRead<T> {
    fn eq(&self, other: &Self) -> bool {
        let same_route = match (&self.current, &other.current) {
            (Some(left), Some(right)) => Arc::ptr_eq(left, right),
            (None, None) => true,
            _ => false,
        };
        same_route
            && self.dispatched_refresh == other.dispatched_refresh
            && self.answer == other.answer
    }
}

impl<T> FolderRead<T> {
    pub(crate) fn unstamped(answer: Result<T, RequestError>) -> Self {
        Self {
            answer,
            current: None,
            dispatched_refresh: None,
        }
    }

    pub(crate) fn map<U>(self, wrap: impl FnOnce(T) -> U) -> FolderRead<U> {
        FolderRead {
            answer: self.answer.map(wrap),
            current: self.current,
            dispatched_refresh: self.dispatched_refresh,
        }
    }

    /// The caller's refresh generation when this read was dispatched.
    /// Sources without refresh sampling leave this unset.
    pub fn dispatched_refresh(&self) -> Option<u64> {
        self.dispatched_refresh
    }

    /// The route a deferred status request must use, when the source routes reads.
    pub fn route(&self) -> Option<FolderRoute> {
        self.current.clone().map(FolderRoute)
    }

    /// None means the source's route has changed, not a listing failure.
    /// Check on adoption, not just before the background callback.
    pub fn take_current(self) -> Option<Result<T, RequestError>> {
        self.current
            .as_ref()
            .is_none_or(|route| route.load(Ordering::Acquire))
            .then_some(self.answer)
    }
}

/// One resolved raster asset and the document that owns its request.
/// The workspace route uses the original session and the resolved path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentImageRequest {
    /// The session whose machine and workspace answer the read.
    pub session: SessionKey,
    /// The root recorded when the document was opened.
    pub root: Arc<str>,
    /// The document's workspace-relative path.
    pub document: Arc<str>,
    /// The asset's resolved workspace-relative path.
    pub path: Arc<str>,
}

/// Signals a source received together, and when it received them. The
/// folder measures how long state waited from `received`, so time spent
/// queued in the channel counts.
#[derive(Clone, Debug, PartialEq)]
pub struct Batch {
    pub signals: Vec<Signal>,
    pub received: Instant,
}

impl Batch {
    /// A batch received now.
    pub fn now(signals: Vec<Signal>) -> Self {
        Self {
            signals,
            received: Instant::now(),
        }
    }
}

/// What a followed session's stream reports.
#[derive(Clone, Debug, PartialEq)]
pub enum Signal {
    /// A connection came up; the replay of missed events follows and ends
    /// with a `live` frame.
    Connected,
    /// Journal lineage for the preceding connection.
    Lineage(Arc<str>),
    /// The endpoint that accepted the preceding connection, when the source
    /// can identify it. The folder publishes it with the replayed session.
    FollowOrigin(Arc<DirectoryRoute>),
    /// The connection dropped; the source reconnects.
    Lost(Arc<str>),
    /// The server no longer has the events after the last sequence: drop
    /// everything, the replay starts from zero.
    Reset,
    /// The session does not exist.
    Missing,
    /// The session does not exist; the server's refusal explains why.
    MissingReason(Arc<str>),
    /// A persisted event or a live frame.
    Event(Box<Event>),
    /// A persisted event that could not be decoded, with why; the stream
    /// moves past it.
    Unreadable(u64, Arc<str>),
    /// The server's keep-alive on a quiet stream.
    KeepAlive,
}

impl From<ev_client::Signal> for Signal {
    fn from(signal: ev_client::Signal) -> Self {
        match signal {
            ev_client::Signal::Connected => Self::Connected,
            ev_client::Signal::Lineage(id) => Self::Lineage(id.into()),
            ev_client::Signal::Lost(why) => Self::Lost(why.into()),
            ev_client::Signal::Reset => Self::Reset,
            ev_client::Signal::Event(event) => Self::Event(event),
            ev_client::Signal::KeepAlive => Self::KeepAlive,
            ev_client::Signal::Unreadable(seq, why) => Self::Unreadable(seq, why.into()),
        }
    }
}

/// What a refresh of every machine answers: each machine with its
/// sessions, or `None` for a source with no other view than the
/// directory.
pub type Relisted = Result<Option<Vec<(Arc<str>, Vec<crate::directory::Summary>)>>, RequestError>;

/// A source of sessions and of the directory.
pub trait Source: Send + Sync + 'static {
    /// Streams one session from `after`: batches of signals, each stamped
    /// with when the source received it, until cancelled. Reconnection is
    /// the source's job. Sending awaits when the folder is behind.
    ///
    /// `after` is the last persisted sequence the folder has, or zero for
    /// an empty folder. A server that no longer has it makes the stream
    /// begin with `Signal::Reset` and replay from zero.
    ///
    /// A session that does not exist is reported with `Signal::Missing`
    /// or `Signal::MissingReason` when the source has a server reason;
    /// the future may then return. The hub starts it again after a
    /// backoff (a subagent call can show before its child session exists)
    /// and publishes that signal only after about 20 s of that.
    fn follow(
        &self,
        session: SessionKey,
        after: u64,
        cancel: CancellationToken,
        out: Sender<Batch>,
    ) -> BoxFuture<'static, ()>;

    /// Sends `command` to `session` and says whether the server took it.
    /// A command changes no transcript here: its effect arrives as the
    /// server's event through [`Source::follow`]. The hub sends one
    /// session's commands one after another. A source that cannot send
    /// commands keeps this default, which refuses them.
    fn request(
        &self,
        session: SessionKey,
        command: Command,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        let _ = (session, command);
        Box::pin(async { Err(RequestError::new("this source sends no commands")) })
    }

    /// Sends an input, goal change, or setup under the original session binding.
    /// A Plan mode selection returns its journal receipt when available. Sources
    /// must implement this explicitly; delegating to an unguarded request is unsafe.
    fn request_submit(
        &self,
        _session: SessionKey,
        _command: Command,
        _binding: crate::SubmitBinding,
    ) -> BoxFuture<'static, Result<Option<ev_protocol::command::Accepted>, RequestError>> {
        Box::pin(async { Err(RequestError::new("this source cannot send bound commands")) })
    }

    /// Selects Plan mode and returns its journal receipt when available.
    fn request_planning(
        &self,
        session: SessionKey,
        enabled: bool,
    ) -> BoxFuture<'static, Result<Option<ev_protocol::command::Accepted>, RequestError>> {
        let answer = self.request(session, Command::Planning { enabled });
        Box::pin(async move { answer.await.map(|()| None) })
    }

    /// Sends a guarded title command and returns the exact edit when the
    /// source can report it. The follow still owns the session's facts.
    fn request_with_title_receipt(
        &self,
        session: SessionKey,
        command: Command,
    ) -> BoxFuture<'static, Result<Option<TitleEdit>, RequestError>> {
        let answer = self.request(session, command);
        Box::pin(async move { answer.await.map(|()| None) })
    }

    /// Sends a command only through the registration that admitted the start.
    fn request_on_route(
        &self,
        _session: SessionKey,
        _command: Command,
        _route: DirectoryRoute,
    ) -> BoxFuture<'static, Result<Option<TitleEdit>, RequestError>> {
        Box::pin(async { Err(RequestError::new(START_ROUTE_LOST)) })
    }

    /// Fetches the bytes of the blob `reference` (the hex SHA-256 an
    /// attachment names) of `session`. The future never blocks a runtime
    /// worker: a source whose client call blocks runs it on the blocking
    /// pool. A source that holds no blobs keeps this default, which
    /// refuses.
    fn blob(
        &self,
        session: SessionKey,
        reference: Arc<str>,
    ) -> BoxFuture<'static, Result<Arc<[u8]>, RequestError>> {
        let _ = (session, reference);
        Box::pin(async { Err(RequestError::new("this source holds no blobs")) })
    }

    /// Reads a raster asset of the requesting document. The future
    /// must not block a runtime thread.
    fn document_image(
        &self,
        request: DocumentImageRequest,
    ) -> BoxFuture<'static, Result<Arc<[u8]>, RequestError>> {
        let _ = request;
        Box::pin(async { Err(RequestError::new("this source reads no document images")) })
    }

    /// Reads an image on the same registration that supplied the feed.
    fn document_image_on(
        &self,
        request: DocumentImageRequest,
        route: Option<DirectoryRoute>,
    ) -> BoxFuture<'static, Result<Arc<[u8]>, RequestError>> {
        if route.is_some_and(|route| !route.is_current()) {
            return Box::pin(async { Err(RequestError::new("The machine connection changed")) });
        }
        self.document_image(request)
    }

    /// The models and efforts the server of `machine` offers a session.
    /// A source that has no models keeps this default, which refuses.
    fn models(&self, machine: Arc<str>) -> BoxFuture<'static, Result<Models, RequestError>> {
        let _ = machine;
        Box::pin(async { Err(RequestError::new("this source lists no models")) })
    }

    /// Refreshes the route to `machine` before an explicit machine-page
    /// check. Completion means discovery finished; it does not verify
    /// provider credentials. Synthetic sources can keep the no-op.
    fn refresh_machine(&self, machine: Arc<str>) -> BoxFuture<'static, Result<(), RequestError>> {
        let _ = machine;
        Box::pin(async { Ok(()) })
    }

    /// Binds a voice attempt only if this machine still has the followed origin.
    fn voice_route(
        &self,
        _machine: &str,
        _origin: &DirectoryRoute,
    ) -> Option<(ev_client::Client, DirectoryRoute)> {
        None
    }

    /// The network target for pairing a phone with a known machine.
    fn phone_pairing(
        &self,
        _machine: Arc<str>,
    ) -> BoxFuture<'static, Result<Option<ev_client::pairing::Target>, RequestError>> {
        Box::pin(async { Ok(None) })
    }

    /// What `machine`'s server says of itself (`/v1/info`): its name,
    /// its API, and the defaults it starts a session with. A source that
    /// has no servers keeps this default, which refuses.
    fn info(&self, machine: Arc<str>) -> BoxFuture<'static, Result<ev_client::Info, RequestError>> {
        let _ = machine;
        Box::pin(async { Err(RequestError::new("this source has no server information")) })
    }

    /// What runs on `machine`'s server's machine
    /// (`/v1/server/machine`): its sessions' background commands and the
    /// directories they work in. A source that has no servers keeps this
    /// default, which refuses.
    fn machine_report(
        &self,
        machine: Arc<str>,
    ) -> BoxFuture<'static, Result<ev_client::MachineReport, RequestError>> {
        let _ = machine;
        Box::pin(async { Err(RequestError::new("this source has no machine reports")) })
    }

    /// Asks the provider configuration of `machine`'s server: reads it, or
    /// writes defaults, connections or a login with the revision the
    /// caller read. A source with no providers keeps this default, which
    /// refuses.
    fn providers(
        &self,
        machine: Arc<str>,
        request: crate::providers::ProviderRequest,
    ) -> BoxFuture<'static, Result<crate::providers::Providers, crate::providers::ProviderError>>
    {
        let _ = (machine, request);
        Box::pin(async {
            Err(crate::providers::ProviderError::new(
                "this source has no providers",
            ))
        })
    }

    /// Starts a session on `machine`, or answers the one that `create`'s
    /// id already started, and names it. The directory lists it with its
    /// next listing. A source that starts no sessions keeps this
    /// default, which refuses.
    fn create_session(
        &self,
        machine: Arc<str>,
        create: Create,
    ) -> BoxFuture<'static, Result<CreatedSession, RequestError>> {
        let _ = (machine, create);
        Box::pin(async { Err(RequestError::new("this source starts no sessions")) })
    }

    /// Whether the machine's server has an assistant. An answer that did
    /// not come is an error, not no.
    fn has_assistant(&self, machine: Arc<str>) -> BoxFuture<'static, Result<bool, RequestError>> {
        let _ = machine;
        Box::pin(async { Ok(false) })
    }

    /// The machine's assistant: its one lasting session, which the server
    /// creates on first use.
    fn assistant(
        &self,
        machine: Arc<str>,
    ) -> BoxFuture<'static, Result<CreatedSession, RequestError>> {
        let _ = machine;
        Box::pin(async { Err(RequestError::new("this source has no assistant")) })
    }

    /// Starts a session with prepared volume inputs, or answers an exact retry.
    fn create_volume_session(
        &self,
        machine: Arc<str>,
        create: ev_client::VolumeSessionCreate,
        progress: Box<dyn Fn(&str) + Send>,
    ) -> BoxFuture<'static, Result<CreatedSession, RequestError>> {
        let _ = (machine, create, progress);
        Box::pin(async {
            Err(RequestError::new(
                "this source cannot prepare volume sessions",
            ))
        })
    }

    /// Prepares the sources of `session` again after one failed.
    fn retry_workspace(&self, session: SessionKey) -> BoxFuture<'static, Result<(), RequestError>> {
        let _ = session;
        Box::pin(async { Err(RequestError::new("this source prepares no workspaces")) })
    }

    /// Starts a volume on a route already resolved by a read.
    fn create_routed_volume_session(
        &self,
        machine: Arc<str>,
        route: DirectoryRoute,
        create: ev_client::VolumeSessionCreate,
        progress: Box<dyn Fn(&str) + Send>,
    ) -> BoxFuture<'static, Result<CreatedSession, RequestError>> {
        let _ = (machine, route, create, progress);
        Box::pin(async {
            Err(RequestError::new(
                "This source cannot start a session on a pinned route",
            ))
        })
    }

    /// Reads a nonblocking question card of `session` and the target its
    /// operations name. A source without cards keeps this default.
    fn question(
        &self,
        session: SessionKey,
        question: String,
    ) -> BoxFuture<'static, Result<ev_protocol::async_question::Detail, RequestError>> {
        let _ = (session, question);
        Box::pin(async { Err(RequestError::new("this source has no question cards")) })
    }

    /// Forks an exact recorded boundary, then sends the frozen first input if present.
    fn fork(
        &self,
        source: SessionKey,
        request: ForkRequest,
    ) -> BoxFuture<'static, Result<Forked, RequestError>> {
        let _ = (source, request);
        Box::pin(async { Err(RequestError::new("this source cannot fork sessions")) })
    }

    /// Regenerates the AI title and summary of `session` (a call that
    /// takes a model's time, so the future may run for minutes). With
    /// `replace_title`, the custom title the caller saw, a successful
    /// refresh also clears it, unless a newer one replaced it meanwhile.
    /// A source that has no labels keeps this default, which refuses.
    fn refresh_label(
        &self,
        session: SessionKey,
        replace_title: Option<ev_protocol::Edited>,
    ) -> BoxFuture<'static, Result<Refreshed, RequestError>> {
        let _ = (session, replace_title);
        Box::pin(async { Err(RequestError::new("this source writes no labels")) })
    }

    /// The path of the file that holds `session`'s journal on its
    /// machine: the server's sessions directory and `<id>.jsonl`.
    fn journal_path(
        &self,
        session: SessionKey,
    ) -> BoxFuture<'static, Result<String, RequestError>> {
        let _ = session;
        Box::pin(async { Err(RequestError::new("this source has no journals")) })
    }

    /// Uploads for the same observed owner as the eventual input.
    /// `progress` receives the total number of bytes sent so far.
    fn upload(
        &self,
        _session: SessionKey,
        image: Image,
        _progress: Arc<dyn Fn(usize) + Send + Sync>,
        _binding: crate::SubmitBinding,
    ) -> BoxFuture<'static, Result<Attachment, UploadError>> {
        Box::pin(async move {
            Err(UploadError::Failed {
                name: image.name.into(),
                reason: "this source takes no images".into(),
            })
        })
    }

    /// Pins the memory endpoint for a watch's facts, proposals, stream
    /// and multi-step writes. The synthetic default delegates to this
    /// fixed source; a routed source overrides it with its bound client.
    fn bind_memory(
        self: Arc<Self>,
        machine: Arc<str>,
    ) -> BoxFuture<'static, Result<Arc<crate::MemoryConnection>, RequestError>> {
        Box::pin(async move {
            Ok(Arc::new(crate::MemoryConnection::from_source(
                self, machine,
            )))
        })
    }

    /// Asks the memory store of `machine`'s server. A server with memory
    /// off refuses. A source that has no memory keeps this default, which
    /// refuses.
    fn memory(
        &self,
        machine: Arc<str>,
        request: MemoryRequest,
    ) -> BoxFuture<'static, Result<MemoryAnswer, RequestError>> {
        let _ = (machine, request);
        Box::pin(async { Err(RequestError::new("this source keeps no memory")) })
    }

    /// Streams the versions `machine`'s memory store writes after `after`
    /// into `out`, until the stream ends or fails (which it reports) or
    /// `out` is closed. A version with `seq` zero is the store's `ready`
    /// frame or a keep-alive. Reconnecting is the caller's job. A source
    /// that has no memory keeps this default, which refuses.
    fn watch_memory(
        &self,
        machine: Arc<str>,
        after: u64,
        out: tokio::sync::mpsc::UnboundedSender<ev_protocol::Version>,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        let _ = (machine, after, out);
        Box::pin(async { Err(RequestError::new("this source keeps no memory")) })
    }

    /// Streams the notifications `machine`'s server raises into `out`:
    /// [`NotifySignal::Snapshot`] first, then each change, until the
    /// stream ends or fails (which it reports) or `out` is closed. The
    /// source does not reconnect: the caller does, and the next stream
    /// starts with a snapshot. A source that has no notifications keeps
    /// this default, which refuses.
    fn watch_notifications(
        &self,
        machine: Arc<str>,
        out: tokio::sync::mpsc::UnboundedSender<NotifySignal>,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        let _ = (machine, out);
        Box::pin(async { Err(RequestError::new("this source has no notifications")) })
    }

    /// The catalog of work projects `machine`'s server keeps, archived
    /// ones included. A source that has no projects keeps this default,
    /// which refuses.
    fn work_projects(
        &self,
        machine: Arc<str>,
    ) -> BoxFuture<'static, Result<Vec<ev_protocol::WorkProject>, RequestError>> {
        let _ = machine;
        Box::pin(async { Err(RequestError::new("this source has no projects")) })
    }

    /// Marks the notifications of `ids` read on `machine`'s server. A
    /// source that has no notifications keeps this default, which
    /// refuses.
    fn read_notifications(
        &self,
        machine: Arc<str>,
        ids: Vec<String>,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        let _ = (machine, ids);
        Box::pin(async { Err(RequestError::new("this source has no notifications")) })
    }

    /// Runs one action of a notification on `machine`'s server. A server
    /// that another client controls refuses with
    /// [`RequestError::NotController`]. A source that has no
    /// notifications keeps this default, which refuses.
    fn act_notification(
        &self,
        machine: Arc<str>,
        act: Act,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        let _ = (machine, act);
        Box::pin(async { Err(RequestError::new("this source has no notifications")) })
    }

    /// Git history or a pinned tree comparison on `machine`.
    fn git_review(
        &self,
        machine: Arc<str>,
        query: ev_protocol::git_review::Query,
    ) -> BoxFuture<'static, Result<ev_protocol::git_review::Answer, RequestError>> {
        let _ = (machine, query);
        Box::pin(async { Err(RequestError::new("this source has no Git review")) })
    }

    fn github_pulls(
        &self,
        machine: Arc<str>,
        request: crate::github_pulls::Request,
    ) -> BoxFuture<'static, Result<crate::github_pulls::Reply, RequestError>> {
        let _ = (machine, request);
        Box::pin(async { Err(RequestError::new("This source has no GitHub access")) })
    }

    /// The route a folder listing of `machine` would start on now, for a
    /// failure that comes without one: a deadline that passed.
    fn directory_route(&self, machine: &str) -> Option<DirectoryRoute> {
        let _ = machine;
        None
    }

    /// The current registration, without a shared cache stamp for absence.
    fn registered_route(&self, machine: &str) -> Option<DirectoryRoute> {
        self.directory_route(machine)
    }

    /// Immediate folders on the selected machine, before a session exists.
    fn host_directories(
        &self,
        machine: Arc<str>,
        path: String,
    ) -> BoxFuture<'static, Result<HostDirectoryReply, RequestError>> {
        let _ = (machine, path);
        Box::pin(async {
            Err(RequestError::new(
                "this source cannot browse host directories",
            ))
        })
    }

    /// One directory of `session`'s workspace (`path` is relative to it;
    /// empty is its root), without git status when the server sends it
    /// separately (`git_deferred`). A source that has no files keeps this
    /// default, which refuses.
    fn list_dir(
        &self,
        session: SessionKey,
        path: String,
    ) -> BoxFuture<'static, Result<DirectoryListing, RequestError>> {
        let _ = (session, path);
        Box::pin(async { Err(RequestError::new("this source lists no files")) })
    }

    /// List a new folder, with an optional local route stamp for deferred adoption.
    fn list_dir_routed(
        &self,
        session: SessionKey,
        path: String,
        _refresh: Arc<AtomicU64>,
    ) -> BoxFuture<'static, Result<FolderRead<DirectoryListing>, RequestError>> {
        let listing = self.list_dir(session, path);
        Box::pin(async move { Ok(FolderRead::unstamped(listing.await)) })
    }

    /// Git status of the names in a directory that [`Source::list_dir`]
    /// listed with `git_deferred`: clean names are absent.
    fn file_status(
        &self,
        session: SessionKey,
        path: String,
    ) -> BoxFuture<'static, Result<DirectoryStatus, RequestError>> {
        let _ = (session, path);
        Box::pin(async { Err(RequestError::new("this source lists no files")) })
    }

    /// Read status on the listing's route, without redirecting to a replacement.
    fn file_status_routed(
        &self,
        session: SessionKey,
        path: String,
        _route: FolderRoute,
    ) -> BoxFuture<'static, Result<DirectoryStatus, RequestError>> {
        let _ = (session, path);
        Box::pin(async { Err(RequestError::new("this source does not route file status")) })
    }

    /// Bind a presented follow origin to a registration for one transcript read.
    /// Sources that cannot verify the association must refuse.
    fn transcript_route(&self, machine: &str, origin: &DirectoryRoute) -> Option<DirectoryRoute> {
        let _ = (machine, origin);
        None
    }

    /// Read a frozen journal incarnation on its bound registration, or refuse.
    fn transcript(
        &self,
        session: SessionKey,
        expected: String,
        route: DirectoryRoute,
    ) -> BoxFuture<'static, Result<String, RequestError>> {
        let _ = (session, expected, route);
        Box::pin(async { Err(RequestError::new("this source does not read transcripts")) })
    }

    /// Read the journal lines after `after` of a frozen incarnation on its
    /// bound registration, or refuse. No lines are the journal's end.
    fn records(
        &self,
        session: SessionKey,
        expected: String,
        route: DirectoryRoute,
        after: u64,
    ) -> BoxFuture<'static, Result<bytes::Bytes, RequestError>> {
        let _ = (session, expected, route, after);
        Box::pin(async { Err(RequestError::new("this source does not read journals")) })
    }

    /// The text of one file of `session`'s workspace (`path` is relative
    /// to it) and its version. A source that has no files keeps this
    /// default, which refuses.
    fn read_file(
        &self,
        session: SessionKey,
        path: String,
    ) -> BoxFuture<'static, Result<FileContent, crate::FileReadError>> {
        let _ = (session, path);
        Box::pin(async { Err(RequestError::new("this source reads no files").into()) })
    }

    /// Working text for an editor, optionally followed by a lazy Git lookup.
    fn open_file(&self, session: SessionKey, path: String) -> BoxFuture<'static, OpenFile> {
        let read = self.read_file(session, path);
        Box::pin(async move { read.await.map(|file| (file, None)) })
    }

    /// Opens a file only on the registration that supplied its path.
    fn open_file_routed(
        &self,
        session: SessionKey,
        path: String,
        route: DirectoryRoute,
    ) -> BoxFuture<'static, OpenFile> {
        if !route.is_current() || self.registered_route(&session.machine).as_ref() != Some(&route) {
            return Box::pin(async { Err(RequestError::new(START_ROUTE_LOST).into()) });
        }
        self.open_file(session, path)
    }

    /// A conditional read for a background file watch. `None` means this source cannot follow files.
    fn check_file(
        &self,
        session: SessionKey,
        path: String,
        version: String,
        route: Option<FolderRoute>,
    ) -> Option<BoxFuture<'static, Result<crate::file::FileCheck, crate::FileReadError>>> {
        let _ = (session, path, version, route);
        None
    }

    /// Saves `file.content` as `file.path` if the file still has
    /// `file.version`, once. A source that has no files keeps this
    /// default, which refuses.
    fn save_file(
        &self,
        session: SessionKey,
        file: FileContent,
    ) -> BoxFuture<'static, Result<FileContent, crate::SaveError>> {
        let _ = (session, file);
        Box::pin(async { Err(RequestError::new("this source saves no files").into()) })
    }

    /// Each file `session` changed, from before its first change to now,
    /// with the net diff its server computes when asked
    /// (`GET /v1/sessions/{id}/changes`). A read: asking again is safe. A
    /// source that has no changes keeps this default, which refuses.
    fn changes(
        &self,
        session: SessionKey,
    ) -> BoxFuture<'static, Result<Vec<ev_protocol::FileChange>, RequestError>> {
        let _ = session;
        Box::pin(async { Err(RequestError::new("this source computes no changes")) })
    }

    /// Archives `session`: closes it and, when `step.owner`, stores its
    /// summary. Sent once; see [`ArchiveError`]. A source that archives
    /// nothing keeps this default, which refuses.
    fn archive(
        &self,
        session: SessionKey,
        step: ArchiveStep,
    ) -> BoxFuture<'static, Result<(), ArchiveError>> {
        let _ = (session, step);
        Box::pin(async {
            Err(ArchiveError::Failed(RequestError::new(
                "this source archives nothing",
            )))
        })
    }

    /// Permanently deletes the archived `session`. Sent once; see
    /// [`DeleteError`]. A source that deletes nothing keeps this default,
    /// which refuses.
    fn delete_session(&self, session: SessionKey) -> BoxFuture<'static, Result<(), DeleteError>> {
        let _ = session;
        Box::pin(async {
            Err(DeleteError::Failed(RequestError::new(
                "this source deletes nothing",
            )))
        })
    }

    /// The machines this source lists, or `None` while it has not found
    /// them all: a deletion is planned only when every one has listed.
    /// A source with a single directory keeps this default.
    fn peers(&self) -> Option<Vec<Arc<str>>> {
        Some(Vec::new())
    }

    /// A fresh full listing of every machine, one by one, for a check
    /// that must not trust the directory's last answer; `Ok(None)` for a
    /// source that has no other view than the directory. Any machine
    /// that does not answer fails the whole call.
    fn relist(&self) -> BoxFuture<'static, Relisted> {
        Box::pin(async { Ok(None) })
    }

    /// Streams directory changes: full listings and/or deltas, until
    /// cancelled.
    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()>;
}

mod client;
#[cfg(feature = "perf")]
pub(crate) use client::summarize;
pub use client::{ClientConfig, ClientSource};
