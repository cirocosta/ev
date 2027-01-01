//! The HTTP boundary and daemon lifecycle. Session work belongs to ev-session.

mod activity;
mod announce;
mod api;
mod assistants;
mod auth;
mod default_skills;
mod error;
mod files;
mod git_review;
mod github;
mod gzip;
mod host;
mod identity;
mod jira;
mod limits;
mod listing;
mod machine;
#[cfg(test)]
mod machine_tests;
mod mcp;
mod mdns;
mod notifications;
mod peers;
mod procs;
mod providers;
mod repositories;
mod review_watches;
mod routes;
pub mod schedules;
mod sessions;
mod ssh;
mod stream;
mod targets;
mod terminal;
mod transport;
mod visual_preview;
mod voice;
mod volumes;

use std::collections::BTreeMap;
use std::future::Future;
use std::io::Read;
use std::net::SocketAddr;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use fs2::FileExt;
use serde_json::{Value, json};
use tokio::sync::watch;

pub use error::ServerError;

/// Explicit process paths and listeners. A session never changes these.
#[derive(Clone, Debug)]
pub struct Config {
    pub state_dir: PathBuf,
    pub config_dir: PathBuf,
    pub cwd: PathBuf,
    pub listen: Option<SocketAddr>,
    pub token: Option<String>,
    pub tailscale: Option<bool>,
    pub tailscale_announce: Option<bool>,
    pub mdns: Option<bool>,
    pub build: String,
    /// Admits the reads of host folders, which keep their permit until the
    /// file system answers. A caller's copy can hold them.
    #[doc(hidden)]
    pub directory_readers: Arc<tokio::sync::Semaphore>,
}

impl Config {
    pub fn new(state_dir: PathBuf, config_dir: PathBuf, cwd: PathBuf) -> Self {
        Self {
            state_dir,
            config_dir,
            cwd,
            listen: None,
            token: None,
            tailscale: None,
            tailscale_announce: None,
            mdns: None,
            build: env!("CARGO_PKG_VERSION").into(),
            directory_readers: Arc::new(tokio::sync::Semaphore::new(2)),
        }
    }
}

/// A request's view of the server: what all requests share, and how the
/// listener it arrived on admits callers. Cloning it costs three counts,
/// however much the server holds.
#[derive(Clone)]
struct App {
    shared: Arc<Shared>,
    /// Whether the listener is the Unix socket, whose callers are trusted.
    trusted: bool,
    /// Recognizes the owner's devices on the Tailscale listener.
    admission: Option<Arc<ev_remote::discovery::Admission>>,
    /// The `Authorization` value that admits a network caller; empty
    /// when the server has no token.
    bearer: Arc<str>,
}
impl std::ops::Deref for App {
    type Target = Shared;
    fn deref(&self) -> &Shared {
        &self.shared
    }
}
impl App {
    /// The same server behind a listener whose callers must be admitted.
    fn untrusted(&self) -> Self {
        Self {
            trusted: false,
            ..self.clone()
        }
    }
    /// The environment of a new session: the one a trusted caller
    /// supplies, else the server's. A network caller cannot set one.
    fn environment(&self, supplied: Vec<String>) -> Vec<String> {
        if self.trusted && !supplied.is_empty() {
            supplied
        } else {
            ev_provider::environment()
                .map(|(k, v)| format!("{k}={v}"))
                .collect()
        }
    }
}
#[cfg(test)]
impl App {
    /// The shared state of an app no listener holds yet, to replace a part.
    fn shared_mut(&mut self) -> &mut Shared {
        Arc::get_mut(&mut self.shared).expect("an app not yet shared")
    }
}

/// The server's parts, composed once at startup.
struct Shared {
    config: Arc<Config>,
    sessions: Arc<ev_session::Manager>,
    schedule_runners: Arc<schedules::Runners>,
    review_watches: review_watches::Watches,
    providers: Arc<ev_provider::config::Store>,
    notifications: Arc<ev_store::notify::Center>,
    notice_queue: Arc<notifications::Queue>,
    results: Arc<ev_store::routine::Store>,
    background: Arc<ev_session::Background>,
    activity: Arc<activity::Cache>,
    activity_turn: Arc<tokio::sync::Mutex<()>>,
    machine: Arc<machine::Cache>,
    host: Arc<host::Cache>,
    repositories: Arc<repositories::Cache>,
    /// GitHub reads and writes with the server's credential.
    github: Arc<ev_session::github::Service>,
    listing: Arc<listing::Cache>,
    /// Directory listings of the files panes, kept while unchanged.
    listings: Arc<files::Listings>,
    /// Replay records as each view projected them, per session.
    projections: Arc<stream::Projections>,
    previews: Arc<visual_preview::Previews>,
    ssh: Arc<ev_remote::ssh::Onboarding>,
    daemon: Arc<ev_remote::tailnet::Daemon>,
    workers: Arc<OnceLock<ev_remote::ssh::WorkerPool>>,
    name: Arc<OnceLock<String>>,
    tailnet_address: OnceLock<SocketAddr>,
    targets: Arc<targets::Targets>,
    voice: Arc<OnceLock<Arc<voice::Service>>>,
    terminals: Arc<terminal::Manager>,
    shutdown: watch::Sender<bool>,
    owner_domain: ev_protocol::OwnerDomain,
    /// Admits blocking handlers, at most [`api::BLOCKING_HANDLERS`] at once.
    handlers: Arc<tokio::sync::Semaphore>,
    /// Admits the work that holds a blocking thread for minutes: preparing
    /// a session's volume, and volume transfers.
    transfers: Arc<tokio::sync::Semaphore>,
    volume_jobs: stream::VolumeJobs,
    /// Request time by route. A reference, so a request reads it without
    /// a count; tests give an app its own.
    requests: &'static routes::Requests,
}

/// Runs until Ctrl-C, SIGTERM, shutdown API, or a listener fails.
pub async fn run(config: Config) -> Result<(), ServerError> {
    use tokio::signal::unix::{SignalKind, signal};
    // before the socket exists: a signal's default action leaves it behind,
    // which clients take for a crash and restart the server.
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    run_until(config, async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
    })
    .await
}

/// Runs with a caller-owned shutdown future.
pub(crate) async fn run_until(
    config: Config,
    stopped: impl Future<Output = ()> + Send + 'static,
) -> Result<(), ServerError> {
    run_with_network(
        config,
        stopped,
        |daemon| async move {
            tokio::task::spawn_blocking(move || ev_remote::discovery::Listener::bind(daemon))
                .await
                .map_err(std::io::Error::other)?
                .map_err(std::io::Error::other)
        },
        mdns::Advertisement::start,
    )
    .await
}

async fn run_with_network<F, B>(
    mut config: Config,
    stopped: impl Future<Output = ()> + Send + 'static,
    bind: F,
    advertise: impl FnOnce(&tokio::net::TcpListener) -> std::io::Result<mdns::Advertisement> + Send,
) -> Result<(), ServerError>
where
    F: FnOnce(Arc<ev_remote::tailnet::Daemon>) -> B + Send + 'static,
    B: Future<Output = std::io::Result<ev_remote::discovery::Listener>> + Send + 'static,
{
    ev_provider::metrics::initialize();
    limits::raise_open_files();
    let _lock = prepare_state(&config.state_dir)?;
    let owner_domain = identity::load(&config.state_dir)?;
    let socket = config.state_dir.join("ev.sock");
    remove_stale_socket(&socket)?;
    let unix = bind_socket(&socket)?;
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
    let _socket_guard = SocketGuard(socket);
    let tcp = match config.listen {
        Some(address) => Some(tokio::net::TcpListener::bind(address).await?),
        None => None,
    };
    if let Some(listener) = &tcp {
        config.listen = Some(listener.local_addr()?);
    }
    let token = listener_token(&config, tcp.is_some())?;
    let (shutdown, _) = watch::channel(false);
    let network = network_settings(&config);
    // before the first session, which captures its skills when it is created.
    default_skills::install(&config.config_dir);
    let app = make_app(config, token, shutdown.clone(), owner_domain)?;
    app.background.start()?;
    // writes that a restart interrupted: queued ones are sent, and ones
    // whose reply was lost are looked for. none is sent twice.
    let github = app.github.clone();
    tokio::spawn(async move { github.recover().await });
    tokio::spawn(warm_pulls(app.github.clone(), shutdown.subscribe()));
    let watchers = Watchers {
        notices: notifications::start(app.clone()),
        reviews: review_watches::start(app.clone()),
    };
    let mut listeners = tokio::task::JoinSet::new();
    let unix_router = router(app.clone());
    let unix_stop = shutdown.subscribe();
    listeners.spawn(async move { transport::serve(unix, unix_router, unix_stop, |_| None).await });
    let mut advertisement = None;
    if let Some(listener) = tcp {
        if network.mdns {
            match advertise(&listener) {
                Ok(service) => advertisement = Some(service),
                Err(error) => eprintln!("ev: LAN discovery unavailable: {error}"),
            }
        }
        let router = network_router(app.untrusted());
        let stop = shutdown.subscribe();
        listeners.spawn(async move { transport::serve(listener, router, stop, Some).await });
    }
    if network.tailnet {
        listeners.spawn(serve_tailnet(
            app.untrusted(),
            bind,
            network.announce,
            shutdown.subscribe(),
        ));
    }
    let mut stop_rx = shutdown.subscribe();
    let ended = tokio::select! {
        ()=stopped=>None,
        _=stop_rx.changed()=>None,
        ended=listeners.join_next()=>ended,
    };
    shutdown.send_replace(true);
    app.volume_jobs.shutdown().await;
    app.notice_queue.wake();
    if let Some(advertisement) = advertisement {
        advertisement.stop().await;
    }
    let mut listener_error = ended.and_then(|result| listener_result(result).err());
    let closed = close(&app, watchers).await;
    while let Some(result) = listeners.join_next().await {
        if let Err(error) = listener_result(result) {
            listener_error = Some(error);
        }
    }
    app.terminals.tasks.close();
    app.terminals.tasks.wait().await;
    listener_error.map_or(closed, Err)
}

/// The token that a TCP listener requires; empty without one.
fn listener_token(config: &Config, listens: bool) -> Result<String, ServerError> {
    if !listens {
        return Ok(String::new());
    }
    let token = config
        .token
        .clone()
        .map_or_else(|| load_token(&config.state_dir), Ok)?;
    if token.is_empty() {
        return Err(ServerError::invalid(
            "a TCP listener requires a nonempty token",
        ));
    }
    Ok(token)
}

/// Keep the pull requests that people read ready, until the server stops.
async fn warm_pulls(github: Arc<ev_session::github::Service>, stop: watch::Receiver<bool>) {
    let warm = async {
        loop {
            github.warm_pull_pass().await;
            let jitter = chrono::Utc::now().timestamp_subsec_nanos() % 31;
            tokio::time::sleep(std::time::Duration::from_secs(300 + u64::from(jitter))).await;
        }
    };
    tokio::select! { () = warm => {}, () = wait_shutdown(stop) => {} }
}

/// Serve the tailnet from when its listener is bound, or nothing if that
/// fails: the other listeners do not depend on it.
async fn serve_tailnet<F, B>(
    mut app: App,
    bind: F,
    announce: bool,
    stop: watch::Receiver<bool>,
) -> std::io::Result<()>
where
    F: FnOnce(Arc<ev_remote::tailnet::Daemon>) -> B + Send + 'static,
    B: Future<Output = std::io::Result<ev_remote::discovery::Listener>> + Send + 'static,
{
    let listener = tokio::select! {
        () = wait_shutdown(stop.clone()) => return Ok(()),
        listener = bind(app.daemon.clone()) => listener,
    };
    let Ok(listener) = listener else {
        wait_shutdown(stop).await;
        return Ok(());
    };
    if *stop.borrow() {
        return Ok(());
    }
    listener.listener.set_nonblocking(true)?;
    let socket = tokio::net::TcpListener::from_std(listener.listener)?;
    let local = socket.local_addr()?;
    let _ = app.tailnet_address.set(local);
    let _ = app.name.set(listener.name.clone());
    let admission = Arc::new(listener.admission);
    app.admission = Some(admission.clone());
    let announce_stop = announce.then(|| stop.clone());
    announce::while_serving(
        transport::serve(socket, network_router(app), stop, Some),
        announce_stop,
        admission,
        &listener.name,
        local,
        announce::PORT,
        listener.online_phones,
    )
    .await
}

/// The tasks that run for as long as the server does.
struct Watchers {
    notices: tokio::task::JoinHandle<()>,
    reviews: tokio::task::JoinHandle<()>,
}

/// Close what the server owns, the sessions and their journals last. Every
/// step runs whatever became of the ones before it; the first error is
/// returned.
async fn close(app: &App, watchers: Watchers) -> Result<(), ServerError> {
    let terminals = app.terminals.clone();
    let terminals = blocking(move || {
        terminals.shutdown();
        Ok(())
    })
    .await;
    if let Some(voice) = app.voice.get() {
        voice.close().await;
    }
    let background = app.background.clone();
    let background = blocking(move || background.shutdown().map_err(Into::into)).await;
    let notices = watchers.notices.await.map_err(ServerError::from);
    let reviews = watchers.reviews.await.map_err(ServerError::from);
    let (ssh, hosts) = (app.ssh.clone(), app.workers.clone());
    let hosts = blocking(move || {
        ssh.close();
        if let Some(hosts) = hosts.get() {
            hosts.close();
        }
        Ok(())
    })
    .await;
    let schedules = app.schedule_runners.clone();
    let schedules = blocking(move || {
        schedules.shutdown();
        Ok(())
    })
    .await;
    let sessions = app.sessions.clone();
    let sessions = blocking(move || sessions.shutdown().map_err(Into::into)).await;
    terminals
        .and(background)
        .and(notices)
        .and(reviews)
        .and(hosts)
        .and(schedules)
        .and(sessions)
}

async fn blocking(
    step: impl FnOnce() -> Result<(), ServerError> + Send + 'static,
) -> Result<(), ServerError> {
    tokio::task::spawn_blocking(step).await?
}

fn listener_result(
    result: Result<std::io::Result<()>, tokio::task::JoinError>,
) -> Result<(), ServerError> {
    result?.map_err(Into::into)
}

#[allow(clippy::too_many_lines)] // process composition is centralized here
fn make_app(
    config: Config,
    token: String,
    shutdown: watch::Sender<bool>,
    owner_domain: ev_protocol::OwnerDomain,
) -> Result<App, ServerError> {
    let config = Arc::new(config);
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| ServerError::invalid("HOME is required to locate provider credentials"))?;
    let codex_home =
        std::env::var_os("CODEX_HOME").map_or_else(|| home.join(".codex"), PathBuf::from);
    let environment: BTreeMap<String, String> = ev_provider::environment().collect();
    let providers = Arc::new(ev_provider::config::Store::new(
        config.config_dir.clone(),
        codex_home.clone(),
        environment.clone(),
    ));
    let hostname = sysinfo::System::host_name()
        .filter(|name| !name.is_empty() && name.len() <= 253 && !name.chars().any(char::is_control))
        .ok_or_else(|| {
            ServerError::internal("a valid OS hostname is required for machine identity")
        })?;
    let notifications = Arc::new(ev_store::notify::Center::open(
        config.state_dir.join("notifications.json"),
    )?);
    let notice_queue = Arc::new(notifications::Queue::new());
    let callback = notice_queue.clone();
    let mut session_config = ev_session::Config::new(config.state_dir.join("sessions"));
    session_config.owner_domain = Some(owner_domain.clone());
    let terminals = Arc::<terminal::Manager>::default();
    let archive_terminals = terminals.clone();
    session_config.archive_terminal_idle = Some(Arc::new(move |session| {
        archive_terminals.idle_for_delegated_archive(session)
    }));
    let daemon = Arc::new(ev_remote::tailnet::Daemon::new());
    let discovery = Arc::new(ev_remote::discovery::Discovery::new(daemon.clone()));
    let workers = Arc::new(OnceLock::new());
    let name = Arc::new(OnceLock::new());
    let targets = Arc::new(targets::Targets {
        config: config.clone(),
        name: name.clone(),
        hostname,
        discovery,
        workers: workers.clone(),
        host: OnceLock::new(),
        presence: notifications::Presence::new(notifications.clone()),
    });
    let resolver_targets = targets.clone();
    let list_targets = targets.clone();
    session_config.remote_children = Some(Arc::new(ev_session::RemotePool::new(
        Arc::new(move |machine| resolver_targets.subagent_client(machine)),
        Arc::new(move |cancel| {
            if cancel.load(std::sync::atomic::Ordering::Acquire) {
                return Err(ev_session::SessionError::new(
                    ev_session::ErrorCode::Cancelled,
                    "machine discovery cancelled",
                ));
            }
            list_targets
                .machines(false)
                .map(|machines| json!(machines))
                .map_err(|e| ev_session::SessionError::unavailable(e.to_string()))
        }),
    )));
    let machine_targets = targets.clone();
    session_config.machine = Some(Arc::new(move || machine_targets.origin_name().to_owned()));
    session_config.provider = Arc::new(ev_provider::Factory {
        home: config.config_dir.clone(),
        codex_home,
        environment,
        version: config.build.clone(),
    });
    session_config
        .config_directory
        .clone_from(&config.config_dir);
    session_config.user_home = home;
    session_config.build.clone_from(&config.build);
    session_config.changed = Some(Arc::new(move |id, kind| {
        if notifications::affects(kind) {
            callback.changed(id);
        }
    }));
    let github = Arc::new(ev_session::github::Service::new(
        config.config_dir.join(ev_session::github::SETTINGS_FILE),
        config.state_dir.join("github"),
    ));
    session_config.github = Some(github.clone());
    let schedule_runners = Arc::new(schedules::Runners::new(&config.state_dir));
    session_config.schedules = Some(schedule_runners.clone());
    // the background's first pass resumes pending bug reports, so
    // listeners need not wait for it.
    let sessions = Arc::new(ev_session::Manager::open(session_config)?);
    if let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        && let Ok(now) = i64::try_from(now.as_secs())
    {
        schedule_runners.discover(&sessions, now)?;
    }
    let host = Arc::new(host::Cache::default());
    let host_owner = host.clone();
    let loaded = Arc::downgrade(&sessions);
    let host_config = config.clone();
    let _ = targets.host.set(Arc::new(move || {
        host_owner.report(
            &host_config.cwd,
            &host_config.state_dir,
            loaded
                .upgrade()
                .map_or_else(Default::default, |sessions| sessions.loaded_counts()),
        )
    }));
    let results = Arc::new(ev_store::routine::Store::new(
        config.state_dir.join("routines"),
    ));
    let background = ev_session::Background::new(sessions.clone(), results.clone());
    let shared = Shared {
        owner_domain,
        config,
        sessions,
        schedule_runners,
        review_watches: review_watches::Watches::default(),
        providers,
        notifications,
        notice_queue,
        results,
        background,
        activity: Arc::new(activity::Cache::default()),
        activity_turn: Arc::default(),
        machine: Arc::new(machine::Cache::default()),
        host,
        repositories: Arc::new(repositories::Cache::default()),
        github,
        listing: Arc::default(),
        listings: Arc::default(),
        projections: Arc::default(),
        previews: Arc::default(),
        ssh: Arc::new(ev_remote::ssh::Onboarding::default()),
        shutdown,
        daemon,
        workers,
        name,
        tailnet_address: OnceLock::new(),
        targets,
        voice: Arc::new(OnceLock::new()),
        terminals,
        handlers: Arc::new(tokio::sync::Semaphore::new(api::BLOCKING_HANDLERS)),
        transfers: Arc::new(tokio::sync::Semaphore::new(api::LONG_WORKERS)),
        volume_jobs: stream::VolumeJobs::default(),
        requests: &routes::REQUESTS,
    };
    Ok(App {
        shared: Arc::new(shared),
        trusted: true,
        admission: None,
        bearer: Arc::from(if token.is_empty() {
            token
        } else {
            format!("Bearer {token}")
        }),
    })
}

/// The ways a server makes itself reachable beyond this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Network {
    tailnet: bool,
    /// Announce the server to the phones of its tailnet.
    announce: bool,
    /// Advertise the TCP listener on the local network.
    mdns: bool,
}

fn network_settings(config: &Config) -> Network {
    let eligible = mdns::eligible(config.listen);
    if let Some(tailscale) = config.tailscale
        && (!tailscale || config.tailscale_announce.is_some())
        && (!eligible || config.mdns.is_some())
    {
        return Network {
            tailnet: tailscale,
            announce: tailscale && config.tailscale_announce == Some(true),
            mdns: eligible && config.mdns == Some(true),
        };
    }

    let path = config.config_dir.join("settings.json");
    let settings = match read_network_settings(&path) {
        Ok(settings) => settings,
        Err(error) => {
            // main could start mDNS without the file when both listener flags
            // were explicit. An unset announcement option must not change that.
            let mdns = eligible && config.tailscale.is_some() && config.mdns == Some(true);
            let note = if eligible && !mdns && config.mdns != Some(false) {
                "; mDNS advertisement disabled"
            } else {
                ""
            };
            eprintln!(
                "ev: {}: {error}; using defaults for unset Tailscale and announcement settings{note}",
                path.display()
            );
            let tailscale = config.tailscale.unwrap_or(true);
            return Network {
                tailnet: tailscale,
                announce: tailscale && config.tailscale_announce.unwrap_or(true),
                mdns,
            };
        }
    };
    let enabled = |key| settings.get(key).and_then(Value::as_bool).unwrap_or(true);
    let tailscale = config.tailscale.unwrap_or_else(|| enabled("tailscale"));
    Network {
        tailnet: tailscale,
        announce: tailscale
            && config
                .tailscale_announce
                .unwrap_or_else(|| enabled("tailscale_announce")),
        mdns: eligible && config.mdns.unwrap_or_else(|| enabled("mdns")),
    }
}

fn read_network_settings(path: &Path) -> Result<serde_json::Map<String, Value>, ServerError> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(serde_json::Map::new());
        }
        Err(error) => return Err(error.into()),
    };
    if bytes.len() > 4 << 20 {
        return Err(ServerError::invalid("settings exceed 4 MiB"));
    }
    serde_json::from_slice(&bytes).map_err(|_| ServerError::invalid("invalid settings JSON"))
}

/// What a listener serves: the route table, called directly. A generic
/// router in front of it would match nothing, and cost each request
/// its boxed clones.
#[derive(Clone)]
struct Serve {
    app: App,
    /// Whether answers may be compressed: over the network only.
    compress: bool,
}
impl tower::Service<axum::http::Request<axum::body::Body>> for Serve {
    type Response = axum::response::Response;
    type Error = std::convert::Infallible;
    type Future =
        std::pin::Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;
    fn poll_ready(
        &mut self,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), Self::Error>> {
        std::task::Poll::Ready(Ok(()))
    }
    fn call(&mut self, request: axum::http::Request<axum::body::Body>) -> Self::Future {
        let app = self.app.clone();
        let compress = self.compress.then(|| gzip::accepted(request.headers()));
        Box::pin(async move {
            let response = api::handle(app, request).await;
            Ok(match compress {
                Some(accepted) => gzip::compress(accepted, response).await,
                None => response,
            })
        })
    }
}

fn router(app: App) -> Serve {
    Serve {
        app,
        compress: false,
    }
}

fn network_router(app: App) -> Serve {
    Serve {
        app,
        compress: true,
    }
}

/// A stream keepalive frame.
pub(crate) fn ping() -> Value {
    // the format of session frames' times.
    let time = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    json!({"time": time, "type": "ping"})
}

async fn wait_shutdown(mut receiver: watch::Receiver<bool>) {
    if *receiver.borrow() {
        return;
    }
    let _ = receiver.changed().await;
}

/// This server's exclusive use of a state directory.
struct StateLock(std::fs::File);

impl Drop for StateLock {
    /// A process forked by another thread shares the lock until it execs, so
    /// closing this descriptor alone can refuse a server started next.
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.0);
    }
}

fn prepare_state(directory: &Path) -> Result<StateLock, ServerError> {
    std::fs::create_dir_all(directory)?;
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed())
        .open(directory.join("server.lock"))?;
    FileExt::try_lock_exclusive(&lock).map_err(|e| {
        ServerError::conflict(format!("another ev server owns this state directory: {e}"))
    })?;
    Ok(StateLock(lock))
}

/// The OS error alone names neither the path nor the remedy, as for one
/// longer than `sun_path`.
fn bind_socket(socket: &Path) -> std::result::Result<tokio::net::UnixListener, ServerError> {
    tokio::net::UnixListener::bind(socket).map_err(|error| {
        ServerError::internal(if error.kind() == std::io::ErrorKind::InvalidInput {
            format!(
                "{}: too long for a Unix socket; set EV_STATE to a shorter directory",
                socket.display()
            )
        } else {
            format!("{}: {error}", socket.display())
        })
    })
}
fn remove_stale_socket(path: &Path) -> Result<(), ServerError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_socket() => std::fs::remove_file(path)?,
        Ok(_) => return Err(ServerError::conflict("ev.sock exists and is not a socket")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

/// The token of `directory`, made on first use. An empty file is one that an
/// older server could not finish, as on a full disk: nothing accepts it, so a
/// new token takes its place.
fn load_token(directory: &Path) -> Result<String, ServerError> {
    let path = directory.join("server-token");
    let flags = rustix::fs::OFlags::NOFOLLOW.bits().cast_signed();
    match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(&path)
    {
        Ok(mut file) => {
            if !file.metadata()?.is_file() {
                return Err(ServerError::invalid("server-token must be a regular file"));
            }
            let mut token = String::new();
            Read::by_ref(&mut file)
                .take(4096)
                .read_to_string(&mut token)?;
            if token.len() >= 4096 {
                return Err(ServerError::invalid("server-token is too large"));
            }
            let token = token.trim();
            if !token.is_empty() {
                return Ok(token.to_owned());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let token = ev_store::random_id(32)?;
    ev_store::fs::replace(&path, format!("{token}\n").as_bytes())?;
    Ok(token)
}

struct SocketGuard(PathBuf);
impl Drop for SocketGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

// manual performance tests count allocations in their own test executable,
// around the allocator the ev binary installs.
#[cfg(all(test, feature = "perf"))]
#[global_allocator]
static ALLOCATOR: ev_session::perf::alloc::Counting<mimalloc::MiMalloc> =
    ev_session::perf::alloc::Counting(mimalloc::MiMalloc);

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether the tailnet, its announcements and mDNS are on.
    fn network(config: &Config) -> (bool, bool, bool) {
        let network = network_settings(config);
        (network.tailnet, network.announce, network.mdns)
    }
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn mdns_defaults_on_and_flag_overrides_settings() {
        let root = tempfile::tempdir().unwrap();
        let mut config = Config::new(
            root.path().join("state"),
            root.path().into(),
            root.path().into(),
        );
        config.listen = Some("0.0.0.0:0".parse().unwrap());
        assert_eq!(network(&config), (true, true, true));
        let settings = root.path().join("settings.json");
        std::fs::write(&settings, r#"{"tailscale":false,"mdns":false}"#).unwrap();
        assert_eq!(network(&config), (false, false, false));
        config.mdns = Some(true);
        assert_eq!(network(&config), (false, false, true));
        std::fs::write(&settings, r#"{"tailscale":true,"mdns":true}"#).unwrap();
        config.mdns = Some(false);
        assert_eq!(network(&config), (true, true, false));
        std::fs::write(&settings, "{").unwrap();
        config.mdns = None;
        assert_eq!(network(&config), (true, true, false));
        config.tailscale = Some(false);
        assert_eq!(network(&config), (false, false, false));
    }

    #[test]
    fn unreadable_settings_keep_tailnet_announcements_on_by_default_and_disable_mdns() {
        let root = tempfile::tempdir().unwrap();
        let mut config = Config::new(
            root.path().join("state"),
            root.path().into(),
            root.path().into(),
        );
        // a directory at the settings path fails even for a privileged user.
        std::fs::create_dir(root.path().join("settings.json")).unwrap();
        assert_eq!(network(&config), (true, true, false));
        config.listen = Some("0.0.0.0:0".parse().unwrap());
        assert_eq!(network(&config), (true, true, false));
        config.tailscale = Some(true);
        config.mdns = Some(true);
        assert_eq!(network(&config), (true, true, true));
        config.mdns = None;
        config.tailscale_announce = Some(false);
        assert_eq!(network(&config), (true, false, false));
    }

    #[tokio::test]
    async fn mdns_responder_failure_keeps_tcp_listener_up() {
        use std::time::Duration;

        let root = tempfile::tempdir().unwrap();
        let mut config = Config::new(
            root.path().join("state"),
            root.path().join("home"),
            root.path().into(),
        );
        config.listen = Some("0.0.0.0:0".parse().unwrap());
        config.tailscale = Some(false);
        config.token = Some("test-token".into());
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let (bound, address) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(run_with_network(
            config,
            async {
                let _ = stopped.await;
            },
            |_| async { panic!("Tailscale was disabled") },
            |listener| {
                bound.send(listener.local_addr().unwrap()).unwrap();
                Err(std::io::Error::other("test responder unavailable"))
            },
        ));
        tokio::time::timeout(Duration::from_secs(5), async {
            let address = address.await.unwrap();
            let mut stream = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, address.port())).await.unwrap();
            stream.write_all(b"GET /v1/info HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer test-token\r\nConnection: close\r\n\r\n").await.unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).await.unwrap();
            assert!(response.starts_with("HTTP/1.1 200"), "{response}");
            stop.send(()).unwrap();
            server.await.unwrap().unwrap();
        }).await.unwrap();
    }

    #[tokio::test]
    async fn network_session_shell_command_is_typed_and_idempotent() {
        use http_body_util::BodyExt as _;
        use tower::ServiceExt as _;

        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("workspace");
        std::fs::create_dir(&cwd).unwrap();
        let config = Config::new(
            root.path().join("state"),
            root.path().join("home"),
            root.path().into(),
        );
        let (shutdown, _) = watch::channel(false);
        let mut app = make_app(config, "secret".into(), shutdown, identity::synthetic()).unwrap();
        app.trusted = false;
        let session_id = "11223344556677889900aabbccddeeff";
        let session = app
            .sessions
            .create(
                session_id,
                cwd.to_str().unwrap(),
                vec!["PATH=/usr/bin:/bin".into()],
                ev_protocol::Settings {
                    ..ev_protocol::Settings::default()
                },
                None,
            )
            .unwrap();
        session.claim("test").unwrap();
        let mut command = json!({
            "type":"shell.run","id":"223344556677889900aabbccddeeff11",
            "command":"printf x >> ran; printf fixture"
        });
        let request = |client: &str, command: &Value| {
            axum::http::Request::post(format!("/v1/sessions/{session_id}/commands"))
                .header("X-Ev-Client", client)
                .header("Authorization", "Bearer secret")
                .body(axum::body::Body::from(command.to_string()))
                .unwrap()
        };
        let route = network_router(app.clone());
        let mut no_auth = request("test", &command);
        no_auth.headers_mut().remove("Authorization");
        assert_eq!(
            route.clone().oneshot(no_auth).await.unwrap().status(),
            axum::http::StatusCode::UNAUTHORIZED
        );
        let invalid = route
            .clone()
            .oneshot(request(
                "test",
                &json!({
                    "type":"shell.run","id":"3344556677889900aabbccddeeff1122",
                    "command":"printf ignored", "cwd":"/"
                }),
            ))
            .await
            .unwrap();
        assert_eq!(invalid.status(), axum::http::StatusCode::BAD_REQUEST);
        let denied = route
            .clone()
            .oneshot(request("observer", &command))
            .await
            .unwrap();
        assert_eq!(denied.status(), axum::http::StatusCode::CONFLICT);
        let bytes = denied.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap()["code"],
            "not_controller"
        );
        for _ in 0..2 {
            let result = route
                .clone()
                .oneshot(request("test", &command))
                .await
                .unwrap();
            let status = result.status();
            let body = result.into_body().collect().await.unwrap().to_bytes();
            assert!(status.is_success(), "{}", String::from_utf8_lossy(&body));
        }
        command["command"] = "true".into();
        let conflict = route.oneshot(request("test", &command)).await.unwrap();
        assert_eq!(conflict.status(), axum::http::StatusCode::CONFLICT);
        wait_for_turn_end(&session).await;
        assert_eq!(std::fs::read(cwd.join("ran")).unwrap(), b"x");
        let events = session.events();
        assert!(events.iter().any(|e| {
            e["message"]["human_shell"] == true
                && e["message"]["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("fixture"))
        }));
        assert!(!events.iter().any(|e| e["type"] == "prompt"));
        app.sessions.shutdown().unwrap();
    }

    async fn wait_for_turn_end(session: &ev_session::Session) {
        let ended = || session.events().iter().any(|e| e["type"] == "turn.end");
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !ended() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }

    #[test]
    fn network_callers_create_sessions_with_the_servers_environment() {
        let root = tempfile::tempdir().unwrap();
        let config = Config::new(
            root.path().join("state"),
            root.path().join("home"),
            root.path().into(),
        );
        let (shutdown, _) = watch::channel(false);
        let mut app = make_app(config, "secret".into(), shutdown, identity::synthetic()).unwrap();
        let supplied = vec!["EV_SUPPLIED=1".to_owned()];
        assert_eq!(app.environment(supplied.clone()), supplied);
        app.trusted = false;
        assert!(
            !app.environment(supplied)
                .contains(&"EV_SUPPLIED=1".to_owned())
        );
        app.sessions.shutdown().unwrap();
    }

    #[tokio::test]
    async fn an_overlong_socket_path_names_its_remedy() {
        let socket = std::env::temp_dir().join("x".repeat(200)).join("ev.sock");
        let error = bind_socket(&socket).unwrap_err().to_string();
        assert!(
            error.contains("set EV_STATE to a shorter directory"),
            "{error}"
        );
        assert!(error.contains("xxxxxxxx"), "{error}");
    }

    #[test]
    fn an_unfinished_token_is_replaced_and_a_whole_one_is_kept() {
        use std::os::unix::fs::MetadataExt as _;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("server-token");
        // match the old writer's private mode even with a group-writable umask.
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        let token = load_token(root.path()).unwrap();
        assert_eq!(token.len(), 64);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("{token}\n")
        );
        assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert_eq!(load_token(root.path()).unwrap(), token);
        std::fs::remove_file(&path).unwrap();
        assert_ne!(load_token(root.path()).unwrap(), token);
        // nothing but the whole file is left.
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn identity_failure_precedes_listeners_and_background() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        std::fs::create_dir(&state).unwrap();
        std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(state.join("server-identity.json"), b"{}").unwrap();
        let config = Config::new(state.clone(), root.path().join("home"), root.path().into());
        assert!(run_until(config, std::future::pending()).await.is_err());
        assert!(!state.join("ev.sock").exists());
        assert!(!state.join("sessions").exists());
        assert_eq!(
            std::fs::read(state.join("server-identity.json")).unwrap(),
            b"{}"
        );
    }

    #[tokio::test]
    async fn local_socket_serves_before_tailnet_binding_finishes() {
        let root = tempfile::tempdir().unwrap();
        let mut config = Config::new(
            root.path().join("state"),
            root.path().join("config"),
            root.path().into(),
        );
        config.tailscale = Some(true);
        let socket = config.state_dir.join("ev.sock");
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, released) = tokio::sync::oneshot::channel();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(run_with_network(
            config,
            async {
                let _ = stopped.await;
            },
            move |_| async move {
                let _ = started.send(());
                let _ = released.await;
                Err(std::io::Error::other("unavailable test tailnet"))
            },
            mdns::Advertisement::start,
        ));
        ready.await.unwrap();
        let mut stream = tokio::net::UnixStream::connect(&socket).await.unwrap();
        stream
            .write_all(b"GET /v1/info HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut response = String::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            stream.read_to_string(&mut response),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(response.starts_with("HTTP/1.1 200"));
        release.send(()).unwrap();
        stop.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(!socket.exists());
    }

    #[tokio::test]
    async fn shutdown_cancels_a_tailnet_binding_that_never_finishes() {
        struct Bound(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Bound {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::Release);
            }
        }
        let root = tempfile::tempdir().unwrap();
        let mut config = Config::new(
            root.path().join("state"),
            root.path().join("config"),
            root.path().into(),
        );
        config.tailscale = Some(true);
        let socket = config.state_dir.join("ev.sock");
        let (started, ready) = tokio::sync::oneshot::channel();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let bound = Bound(cancelled.clone());
        let task = tokio::spawn(run_with_network(
            config,
            async {
                let _ = stopped.await;
            },
            move |_| async move {
                let _bound = bound;
                let _ = started.send(());
                std::future::pending().await
            },
            mdns::Advertisement::start,
        ));
        ready.await.unwrap();
        stop.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(!socket.exists());
        assert!(cancelled.load(std::sync::atomic::Ordering::Acquire));
    }

    #[tokio::test]
    async fn private_socket_serves_and_shutdown_removes_socket() {
        let root = tempfile::tempdir().unwrap();
        let config = Config::new(
            root.path().join("state"),
            root.path().join("home"),
            root.path().into(),
        );
        let socket = config.state_dir.join("ev.sock");
        let skill = config.config_dir.join("skills/ev-gh-review-pr/SKILL.md");
        let task = tokio::spawn(run_until(config, std::future::pending()));
        for _ in 0..100 {
            if socket.exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(
            std::fs::metadata(&socket).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let mut stream = tokio::net::UnixStream::connect(&socket).await.unwrap();
        stream
            .write_all(b"GET /v1/info HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(response.contains(&format!("\"api\":{}", ev_protocol::API)));
        assert!(skill.is_file(), "an answering server has its skills");
        let mut stream = tokio::net::UnixStream::connect(&socket).await.unwrap();
        stream.write_all(b"POST /v1/shutdown HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(!socket.exists());
    }
    #[tokio::test]
    async fn pairing_uses_config_token_over_token_file() {
        let root = tempfile::tempdir().unwrap();
        let mut config = Config::new(
            root.path().join("state"),
            root.path().join("home"),
            root.path().into(),
        );
        config.tailscale = Some(false);
        config.listen = Some("127.0.0.1:0".parse().unwrap());
        config.token = Some("config-pairing-token".into());
        std::fs::create_dir(&config.state_dir).unwrap();
        std::fs::write(
            config.state_dir.join("server-token"),
            "file-pairing-token\n",
        )
        .unwrap();
        let socket = config.state_dir.join("ev.sock");
        let client = ev_client::Client::new(ev_client::Endpoint::Socket(socket.clone()), "test");
        let task = tokio::spawn(run_until(config, std::future::pending()));
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !socket.exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        tokio::task::spawn_blocking(move || {
            let target = client.local_pairing_for_override().unwrap().unwrap();
            assert_eq!(target.token, "config-pairing-token");
            let remote = ev_client::Client::remote(&target.address, &target.token, "test").unwrap();
            assert!(remote.info().is_ok());
            let stale =
                ev_client::Client::remote(&target.address, "file-pairing-token", "test").unwrap();
            assert!(stale.info().is_err());
            client.shutdown().unwrap();
        })
        .await
        .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    #[test]
    fn state_lock_refuses_second_writer_and_socket_replacement() {
        let root = tempfile::tempdir().unwrap();
        let first = prepare_state(root.path()).unwrap();
        assert!(prepare_state(root.path()).is_err());
        // a duplicate shares the lock, as a child does between fork and exec.
        let forked = first.0.try_clone().unwrap();
        drop(first);
        let _next = prepare_state(root.path()).unwrap();
        drop(forked);
        assert!(prepare_state(root.path()).is_err());
        let socket = root.path().join("ev.sock");
        std::fs::write(&socket, "preserve").unwrap();
        assert!(remove_stale_socket(&socket).is_err());
        assert_eq!(std::fs::read_to_string(socket).unwrap(), "preserve");
    }
}
