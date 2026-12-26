//! The production source: sessions and the directory of real ev servers,
//! through `ev-client`.
//!
//! Contract: everything runs on the runtime that polls the futures the
//! [`Source`] methods return. A follow is one async task over a shared
//! HTTP client (one per machine, so 500 follows are 500 connections and
//! one client); a machine's listing is one task. Nothing blocks a worker
//! and no thread belongs to a follow or a machine: the only blocking-pool
//! work is decoding a replay of more than 256 KiB, and converting a
//! listing of more than 1,000 sessions, which would stall the other
//! follows.
//!
//! Machines: the local server (the Unix socket) names the others. It is
//! asked at start, every `discover_interval`, when a machine fails, and
//! when a follow names a machine that is not known yet. A machine that
//! discovery stops finding keeps its last listing and is marked lost
//! (`not found on the tailnet`); once it has stayed missing for
//! `forget_after` its sessions are dropped (an empty listing) and the
//! machine is forgotten, so it can come back as a new one. A listing
//! task asks for its machine's sessions every `list_interval` with the
//! entity tag, so an unchanged directory costs a `304` and sends nothing.
//! [`ClientSource::refresh`] lists now, such as after a command.
//! [`Source::refresh_machine`] waits for fresh discovery before an
//! explicit machine-page health check resolves its route.
//!
//! A machine's endpoint (URL, socket path or token) has a generation
//! that rises when discovery moves it. An open follow waits on it and,
//! on a change, drops its stream and checks the new endpoint against the
//! retained lineage. A mismatch or legacy endpoint resets the folder; a
//! matching lineage resumes at the cursor. A machine that is forgotten and
//! returns at the same endpoint moved nothing.
//!
//! Commands: a request is accepted when the server says so; whether it
//! ran shows in the events of the follow. A command that another
//! client's control refuses fails as `NotController` and claims nothing;
//! see `requests`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::Duration;

use ev_client::{Client, Endpoint, Models, Transport};
use ev_protocol::command::TitleEdit;
use ev_protocol::{Attachment, DirectoryListing, DirectoryStatus};
use tokio::sync::mpsc::Sender;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::{Batch, BoxFuture, DocumentImageRequest, FolderRead, FolderRoute, Source};
use crate::directory::{DirectoryUpdate, SessionKey};
use crate::request::{
    Command, ForkRequest, Forked, Image, Refreshed, RequestError, UploadError, client_error_text,
};

mod directory;
mod follow;
mod notify;
mod registry;
mod requests;

#[cfg(feature = "perf")]
pub(crate) use directory::summarize;
use registry::Registry;

/// How a [`ClientSource`] reaches servers and how often it asks.
#[derive(Clone, Debug)]
pub struct ClientConfig {
    /// The local server; it names the machines of the tailnet.
    pub local: Endpoint,
    /// The id sent as `X-Ev-Client`: a `control` frame names it when this
    /// client controls a session.
    pub client_id: String,
    /// How often each machine's sessions are listed.
    pub list_interval: Duration,
    /// How often the local server is asked for machines.
    pub discover_interval: Duration,
    /// How long a machine discovery does not find is kept, as lost, with
    /// its last sessions.
    pub forget_after: Duration,
}

impl ClientConfig {
    /// The defaults, for the local server at `ev_client::default_socket()`.
    pub fn new(client_id: impl Into<String>) -> Self {
        Self {
            local: Endpoint::Socket(ev_client::default_socket()),
            client_id: client_id.into(),
            list_interval: Duration::from_secs(5),
            discover_interval: Duration::from_secs(60),
            forget_after: Duration::from_mins(15),
        }
    }

    /// Reaches the local server through the socket at `path`.
    #[must_use]
    pub fn socket(mut self, path: impl Into<PathBuf>) -> Self {
        self.local = Endpoint::Socket(path.into());
        self
    }
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self::new(ev_client::new_client_id("ev-desk"))
    }
}

struct Inner {
    config: ClientConfig,
    local: Client,
    /// The local server's transport, or why one cannot be made.
    local_transport: Result<Transport, Arc<str>>,
    registry: Registry,
    /// Counts the requests to list now; a listing task waits on it.
    refresh: watch::Sender<u64>,
}

/// The source over real ev servers.
pub struct ClientSource {
    inner: Arc<Inner>,
    open_files: Option<u64>,
}

impl ClientSource {
    /// A source for `config`. It raises the process's open-file soft limit
    /// toward the hard one first (see [`ClientSource::open_files`]): each
    /// follow over the socket is a descriptor. It connects when the hub
    /// polls its futures, never here.
    pub fn new(config: ClientConfig) -> Self {
        let open_files = ev_client::raise_open_files();
        let local = Client::new(config.local.clone(), config.client_id.clone());
        let local_transport = local
            .transport()
            .map_err(|error| Arc::<str>::from(format!("local ev server: {error}")));
        Self {
            inner: Arc::new(Inner {
                config,
                local,
                local_transport,
                registry: Registry::new(),
                refresh: watch::channel(0).0,
            }),
            open_files,
        }
    }

    /// The process's open-file soft limit after `new` raised it.
    pub fn open_files(&self) -> Option<u64> {
        self.open_files
    }

    /// Lists every machine now, instead of at the next interval. It does
    /// not wait: a machine whose listing has not changed answers `304` and
    /// sends nothing.
    pub fn refresh(&self) {
        self.inner.wake_listings();
    }
}

impl Inner {
    /// Waits briefly for discovery when the registry does not have a route.
    async fn discover_for_request(&self) {
        let _ = tokio::time::timeout(
            Duration::from_secs(10),
            self.discover(Duration::from_secs(2)),
        )
        .await;
    }

    fn wake_listings(&self) {
        self.refresh.send_modify(|n| *n += 1);
    }

    fn listing_wake(&self) -> watch::Receiver<u64> {
        self.refresh.subscribe()
    }
}

async fn transport_of(inner: &Inner, machine: &str) -> Result<Transport, RequestError> {
    if let Some(transport) = inner.registry.transport(machine) {
        return Ok(transport);
    }
    inner.discover_for_request().await;
    inner
        .registry
        .transport(machine)
        .ok_or_else(|| RequestError::new(&inner.registry.unknown(machine)))
}

impl Source for ClientSource {
    fn follow(
        &self,
        session: SessionKey,
        after: u64,
        cancel: CancellationToken,
        out: Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(follow::run(
            Arc::clone(&self.inner),
            session,
            after,
            cancel,
            out,
        ))
    }

    fn request(
        &self,
        session: SessionKey,
        command: Command,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move { requests::run(inner, session, command, None).await.map(drop) })
    }

    fn request_submit(
        &self,
        session: SessionKey,
        command: Command,
        binding: crate::SubmitBinding,
    ) -> BoxFuture<'static, Result<Option<ev_protocol::command::Accepted>, RequestError>> {
        Box::pin(requests::run_submit(
            Arc::clone(&self.inner),
            session,
            command,
            binding,
        ))
    }

    fn request_labels(
        &self,
        session: SessionKey,
        request: ev_protocol::session_labels::SetLabels,
        route: crate::DirectoryRoute,
    ) -> BoxFuture<'static, Result<ev_protocol::session_labels::Receipt, RequestError>> {
        Box::pin(requests::run_labels(
            Arc::clone(&self.inner),
            session,
            request,
            route,
        ))
    }

    fn request_planning(
        &self,
        session: SessionKey,
        enabled: bool,
    ) -> BoxFuture<'static, Result<Option<ev_protocol::command::Accepted>, RequestError>> {
        Box::pin(requests::run_planning(
            Arc::clone(&self.inner),
            session,
            enabled,
        ))
    }

    fn request_with_title_receipt(
        &self,
        session: SessionKey,
        command: Command,
    ) -> BoxFuture<'static, Result<Option<TitleEdit>, RequestError>> {
        Box::pin(requests::run(
            Arc::clone(&self.inner),
            session,
            command,
            None,
        ))
    }

    fn request_on_route(
        &self,
        session: SessionKey,
        command: Command,
        route: crate::DirectoryRoute,
    ) -> BoxFuture<'static, Result<Option<TitleEdit>, RequestError>> {
        Box::pin(requests::run(
            Arc::clone(&self.inner),
            session,
            command,
            Some(route),
        ))
    }

    fn blob(
        &self,
        session: SessionKey,
        reference: Arc<str>,
    ) -> BoxFuture<'static, Result<Arc<[u8]>, RequestError>> {
        Box::pin(requests::blob(Arc::clone(&self.inner), session, reference))
    }

    fn document_image(
        &self,
        request: DocumentImageRequest,
    ) -> BoxFuture<'static, Result<Arc<[u8]>, RequestError>> {
        self.document_image_on(request, None)
    }

    fn document_image_on(
        &self,
        request: DocumentImageRequest,
        route: Option<crate::DirectoryRoute>,
    ) -> BoxFuture<'static, Result<Arc<[u8]>, RequestError>> {
        Box::pin(requests::document_image(
            Arc::clone(&self.inner),
            request,
            route,
        ))
    }

    fn models(&self, machine: Arc<str>) -> BoxFuture<'static, Result<Models, RequestError>> {
        Box::pin(requests::models(Arc::clone(&self.inner), machine))
    }

    fn voice_route(
        &self,
        machine: &str,
        origin: &crate::DirectoryRoute,
    ) -> Option<(Client, crate::DirectoryRoute)> {
        self.inner.registry.voice_route(machine, origin)
    }

    fn phone_pairing(
        &self,
        machine: Arc<str>,
    ) -> BoxFuture<'static, Result<Option<ev_client::pairing::Target>, RequestError>> {
        Box::pin(requests::phone_pairing(self.inner.clone(), machine))
    }

    fn info(&self, machine: Arc<str>) -> BoxFuture<'static, Result<ev_client::Info, RequestError>> {
        Box::pin(requests::info(Arc::clone(&self.inner), machine))
    }

    fn refresh_machine(&self, machine: Arc<str>) -> BoxFuture<'static, Result<(), RequestError>> {
        Box::pin(requests::refresh_machine(Arc::clone(&self.inner), machine))
    }

    fn machine_report(
        &self,
        machine: Arc<str>,
    ) -> BoxFuture<'static, Result<ev_client::MachineReport, RequestError>> {
        Box::pin(requests::machine_report(Arc::clone(&self.inner), machine))
    }

    fn create_session(
        &self,
        machine: Arc<str>,
        route: Option<crate::DirectoryRoute>,
        create: ev_client::Create,
    ) -> BoxFuture<'static, Result<crate::CreatedSession, RequestError>> {
        Box::pin(requests::create_session(
            Arc::clone(&self.inner),
            machine,
            route,
            create,
        ))
    }

    fn has_assistant(&self, machine: Arc<str>) -> BoxFuture<'static, Result<bool, RequestError>> {
        Box::pin(requests::has_assistant(Arc::clone(&self.inner), machine))
    }

    fn assistant(
        &self,
        machine: Arc<str>,
    ) -> BoxFuture<'static, Result<crate::CreatedSession, RequestError>> {
        Box::pin(requests::assistant(Arc::clone(&self.inner), machine))
    }

    fn assistant_catalog(
        &self,
        machine: Arc<str>,
    ) -> BoxFuture<'static, Result<crate::AssistantCatalog, RequestError>> {
        Box::pin(requests::assistant_catalog(&self.inner, &machine))
    }

    fn create_assistant(
        &self,
        machine: Arc<str>,
        request: ev_protocol::assistants::CreateAssistant,
    ) -> BoxFuture<'static, Result<ev_protocol::assistants::AssistantConfig, RequestError>> {
        Box::pin(requests::named_request(
            &self.inner,
            &machine,
            |t| async move { t.create_assistant(&request).await },
        ))
    }

    fn open_assistant(
        &self,
        machine: Arc<str>,
        id: ev_protocol::assistants::NamedAssistantId,
    ) -> BoxFuture<'static, Result<ev_client::SessionInfo, RequestError>> {
        Box::pin(requests::named_request(
            &self.inner,
            &machine,
            |t| async move { t.open_assistant(&id).await },
        ))
    }

    fn rename_assistant(
        &self,
        machine: Arc<str>,
        id: ev_protocol::assistants::NamedAssistantId,
        request: ev_protocol::assistants::RenameAssistant,
    ) -> BoxFuture<'static, Result<ev_protocol::assistants::AssistantConfig, RequestError>> {
        Box::pin(requests::named_request(
            &self.inner,
            &machine,
            |t| async move { t.rename_assistant(&id, &request).await },
        ))
    }

    fn save_assistant_instructions(
        &self,
        machine: Arc<str>,
        id: ev_protocol::assistants::NamedAssistantId,
        request: ev_protocol::assistants::SaveAssistantInstructions,
    ) -> BoxFuture<'static, Result<ev_protocol::assistants::AssistantConfig, RequestError>> {
        Box::pin(requests::named_request(
            &self.inner,
            &machine,
            |t| async move { t.save_assistant_instructions(&id, &request).await },
        ))
    }

    fn create_volume_session(
        &self,
        machine: Arc<str>,
        create: ev_client::VolumeSessionCreate,
        progress: Box<dyn Fn(&str) + Send>,
    ) -> BoxFuture<'static, Result<crate::CreatedSession, RequestError>> {
        Box::pin(requests::create_volume_session(
            Arc::clone(&self.inner),
            machine,
            create,
            None,
            progress,
        ))
    }

    fn retry_workspace(&self, session: SessionKey) -> BoxFuture<'static, Result<(), RequestError>> {
        Box::pin(requests::retry_workspace(Arc::clone(&self.inner), session))
    }

    fn create_routed_volume_session(
        &self,
        machine: Arc<str>,
        route: crate::DirectoryRoute,
        create: ev_client::VolumeSessionCreate,
        progress: Box<dyn Fn(&str) + Send>,
    ) -> BoxFuture<'static, Result<crate::CreatedSession, RequestError>> {
        Box::pin(requests::create_volume_session(
            Arc::clone(&self.inner),
            machine,
            create,
            Some(route),
            progress,
        ))
    }

    fn fork(
        &self,
        source: SessionKey,
        request: ForkRequest,
    ) -> BoxFuture<'static, Result<Forked, RequestError>> {
        Box::pin(requests::fork(Arc::clone(&self.inner), source, request))
    }

    fn question(
        &self,
        session: SessionKey,
        question: String,
    ) -> BoxFuture<'static, Result<ev_protocol::async_question::Detail, RequestError>> {
        Box::pin(requests::question(
            Arc::clone(&self.inner),
            session,
            question,
        ))
    }

    fn refresh_label(
        &self,
        session: SessionKey,
    ) -> BoxFuture<'static, Result<Refreshed, RequestError>> {
        Box::pin(requests::refresh_label(Arc::clone(&self.inner), session))
    }

    fn upload(
        &self,
        session: SessionKey,
        image: Image,
        progress: Arc<dyn Fn(usize) + Send + Sync>,
        binding: crate::SubmitBinding,
    ) -> BoxFuture<'static, Result<Attachment, UploadError>> {
        Box::pin(requests::upload(
            Arc::clone(&self.inner),
            session,
            image,
            progress,
            binding,
        ))
    }

    fn providers(
        &self,
        machine: Arc<str>,
        request: crate::providers::ProviderRequest,
    ) -> BoxFuture<'static, Result<crate::providers::Providers, crate::providers::ProviderError>>
    {
        Box::pin(requests::providers(
            Arc::clone(&self.inner),
            machine,
            request,
        ))
    }

    fn watch_notifications(
        &self,
        machine: Arc<str>,
        out: tokio::sync::mpsc::UnboundedSender<ev_client::NotifySignal>,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        Box::pin(notify::watch(Arc::clone(&self.inner), machine, out))
    }

    fn read_notifications(
        &self,
        machine: Arc<str>,
        ids: Vec<String>,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        Box::pin(notify::read(Arc::clone(&self.inner), machine, ids))
    }

    fn act_notification(
        &self,
        machine: Arc<str>,
        act: ev_client::Act,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        Box::pin(notify::act(Arc::clone(&self.inner), machine, act))
    }

    fn git_review(
        &self,
        machine: Arc<str>,
        query: ev_protocol::git_review::Query,
    ) -> BoxFuture<'static, Result<ev_protocol::git_review::Answer, RequestError>> {
        Box::pin(requests::git_review(
            Arc::clone(&self.inner),
            machine,
            query,
        ))
    }

    fn schedules(
        &self,
        session: SessionKey,
        act: Option<crate::ScheduleAct>,
    ) -> BoxFuture<'static, Result<Vec<ev_client::ScheduleStatus>, RequestError>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            let refused = |error| RequestError::new(&client_error_text(&error));
            let transport = transport_of(&inner, &session.machine).await?;
            if let Some(act) = act {
                transport
                    .control_schedule(&act.id, act.revision, act.control)
                    .await
                    .map_err(refused)?;
            }
            transport
                .session_schedules(&session.id)
                .await
                .map_err(refused)
        })
    }

    fn github_pulls(
        &self,
        machine: Arc<str>,
        request: crate::github_pulls::Request,
    ) -> BoxFuture<'static, Result<crate::github_pulls::Reply, RequestError>> {
        Box::pin(requests::github_pulls(
            Arc::clone(&self.inner),
            machine,
            request,
        ))
    }

    fn directory_route(&self, machine: &str) -> Option<crate::DirectoryRoute> {
        Some(self.inner.registry.directory_route(machine))
    }

    fn registered_route(&self, machine: &str) -> Option<crate::DirectoryRoute> {
        self.inner.registry.registered_route(machine)
    }

    fn transcript_route(
        &self,
        machine: &str,
        origin: &crate::DirectoryRoute,
    ) -> Option<crate::DirectoryRoute> {
        self.inner.registry.transcript_route(machine, origin)
    }

    fn host_directories(
        &self,
        machine: Arc<str>,
        path: String,
    ) -> BoxFuture<'static, Result<crate::HostDirectoryReply, RequestError>> {
        Box::pin(requests::host_directories(
            Arc::clone(&self.inner),
            machine,
            path,
        ))
    }

    fn list_dir(
        &self,
        session: SessionKey,
        path: String,
    ) -> BoxFuture<'static, Result<DirectoryListing, RequestError>> {
        let result = requests::list_dir(Arc::clone(&self.inner), session, path, None);
        Box::pin(async move { result.await?.answer })
    }

    fn list_dir_routed(
        &self,
        session: SessionKey,
        path: String,
        refresh: Arc<AtomicU64>,
    ) -> BoxFuture<'static, Result<FolderRead<DirectoryListing>, RequestError>> {
        Box::pin(requests::list_dir(
            Arc::clone(&self.inner),
            session,
            path,
            Some(refresh),
        ))
    }

    fn file_status(
        &self,
        session: SessionKey,
        path: String,
    ) -> BoxFuture<'static, Result<DirectoryStatus, RequestError>> {
        Box::pin(requests::file_status(
            Arc::clone(&self.inner),
            session,
            path,
            None,
        ))
    }

    fn file_status_routed(
        &self,
        session: SessionKey,
        path: String,
        route: FolderRoute,
    ) -> BoxFuture<'static, Result<DirectoryStatus, RequestError>> {
        Box::pin(requests::file_status(
            Arc::clone(&self.inner),
            session,
            path,
            Some(route),
        ))
    }

    fn read_file(
        &self,
        session: SessionKey,
        path: String,
    ) -> BoxFuture<'static, Result<ev_protocol::FileContent, crate::FileReadError>> {
        Box::pin(requests::read_file(Arc::clone(&self.inner), session, path))
    }

    fn open_file(&self, session: SessionKey, path: String) -> BoxFuture<'static, crate::OpenFile> {
        Box::pin(requests::open_file(Arc::clone(&self.inner), session, path))
    }

    fn check_file(
        &self,
        session: SessionKey,
        path: String,
        version: String,
        route: Option<crate::FolderRoute>,
    ) -> Option<BoxFuture<'static, Result<crate::file::FileCheck, crate::FileReadError>>> {
        Some(Box::pin(requests::check_file(
            Arc::clone(&self.inner),
            session,
            path,
            version,
            route,
        )))
    }

    fn save_file(
        &self,
        session: SessionKey,
        file: ev_protocol::FileContent,
    ) -> BoxFuture<'static, Result<ev_protocol::FileContent, crate::SaveError>> {
        Box::pin(requests::save_file(Arc::clone(&self.inner), session, file))
    }

    fn archive(
        &self,
        session: SessionKey,
        step: crate::archive_ops::ArchiveStep,
    ) -> BoxFuture<'static, Result<(), crate::archive_ops::ArchiveError>> {
        Box::pin(requests::archive(Arc::clone(&self.inner), session, step))
    }

    fn peers(&self) -> Option<Vec<Arc<str>>> {
        // no machine found yet: nothing to say they have listed
        let names = self.inner.registry.names();
        (!names.is_empty()).then_some(names)
    }

    fn relist(&self) -> BoxFuture<'static, crate::source::Relisted> {
        Box::pin(directory::relist(Arc::clone(&self.inner)))
    }

    fn delete_session(
        &self,
        session: SessionKey,
    ) -> BoxFuture<'static, Result<(), crate::archive_ops::DeleteError>> {
        Box::pin(requests::delete_session(Arc::clone(&self.inner), session))
    }

    fn transcript(
        &self,
        session: SessionKey,
        expected: String,
        route: crate::DirectoryRoute,
    ) -> BoxFuture<'static, Result<String, RequestError>> {
        Box::pin(requests::transcript(
            Arc::clone(&self.inner),
            session,
            expected,
            route,
        ))
    }

    fn records(
        &self,
        session: SessionKey,
        expected: String,
        route: crate::DirectoryRoute,
        after: u64,
    ) -> BoxFuture<'static, Result<bytes::Bytes, RequestError>> {
        Box::pin(requests::records(
            Arc::clone(&self.inner),
            session,
            expected,
            route,
            after,
        ))
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(directory::run(Arc::clone(&self.inner), cancel, out))
    }
}
