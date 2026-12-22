//! A fake ev server for tests: HTTP/1.1 on a Unix socket in a temporary
//! directory, built on tokio only, scripted by the test.
//! An optional owned loopback listener serves these routes read-only.
//!
//! It speaks the routes the production source uses, as the real server
//! does (crates/ev-server/src/stream.rs and docs/http-api*.md):
//!
//! - `GET /v1/info`: `{"api", "name", "build", "defaults"}`.
//! - `GET /v1/machines`: the scripted machines.
//! - `GET /v1/models`: the scripted models and efforts.
//! - `GET /v1/sessions`: the scripted listing with an `ETag`; a matching
//!   `If-None-Match` is a bodyless `304`.
//! - `GET /v1/sessions/{id}/events?after=N`: `application/x-ndjson`,
//!   chunked: the journal after `N` in chunks of at most 64 KiB, then a
//!   `live` frame (`{"time","type":"live","live":{controller,status,text}}`),
//!   then new records and frames as the test pushes them, and a `ping`
//!   frame on the scripted interval. `after` past the journal's end is
//!   `409` `cursor`, an unknown session `404` `not_found`, both as the
//!   `{"error","code"}` body of the real errors.
//! - `GET /v1/sessions/{id}/blobs/{reference}`: the scripted bytes of a
//!   blob (`set_blob`), `404` `not_found` for any other.
//! - `POST /v1/sessions/{id}/commands`: answers `{"seq": N}`; a client
//!   other than the controller gets `409` `not_controller`, and
//!   `control.claim` makes the caller the controller.
//!
//! Every response closes its connection, which is what a client that
//! keeps no idle connections expects.

#![allow(dead_code)] // each test file uses part of it.

use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, UnixListener};
use tokio::runtime::{Builder, Runtime};
use tokio::sync::{oneshot, watch};

trait Wire: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Wire for T {}

/// a response phase held by the test; dropping release ends its handler.
pub struct HeldResponse {
    pub entered: oneshot::Receiver<()>,
    pub release: oneshot::Sender<()>,
}

struct ResponseGate {
    entered: oneshot::Sender<()>,
    release: oneshot::Receiver<()>,
}

#[derive(Clone)]
struct WorkspaceImage {
    root: Option<String>,
    bytes: Vec<u8>,
}

/// What the next connection to a session's event stream gets.
#[derive(Clone, Debug)]
pub enum Attempt {
    NotFound,
    /// The server refuses the cursor.
    Cursor,
    /// An ordinary stream that closes after sending this many records.
    DropAfter(usize),
}

/// What the next command gets instead of the ordinary answer.
#[derive(Clone, Debug)]
pub enum Fault {
    /// The connection closes without an answer.
    Drop,
    /// An error with this status and code.
    Refuse(u16, &'static str),
}

/// A request the server saw.
#[derive(Clone, Debug)]
pub struct Seen {
    pub method: String,
    pub path: String,
    pub client: String,
    pub if_none_match: Option<String>,
    pub body: Value,
    /// The body as it came, and its declared type and length.
    pub raw: Vec<u8>,
    pub content_type: String,
    pub chunked: bool,
}

#[derive(Default)]
struct Journal {
    /// The persisted records, one line each; line `n` has `seq` `n + 1`.
    lines: Vec<String>,
    /// Transient frames pushed so far, by their index.
    frames: Vec<String>,
    attempts: VecDeque<Attempt>,
    hidden: bool,
}

struct State {
    api: u32,
    capabilities: Vec<String>,
    name: String,
    machines: Vec<Value>,
    models: Value,
    /// Where the server says it keeps its journals.
    sessions_directory: String,
    /// The listing and the git status of a directory, by session and path.
    dirs: HashMap<(String, String), Value>,
    statuses: HashMap<(String, String), Value>,
    /// The text and version of a file, by session and path; a save that
    /// names another version is refused `conflict`.
    files: HashMap<(String, String), (String, String)>,
    file_check_gates: HashMap<(String, String), ResponseGate>,
    /// What reading a file answers instead of its text: status, code, words.
    file_refusals: HashMap<(String, String), (u16, String, String)>,
    /// What a route outside the session's own answers, by method and path
    /// (the query left out): a status and a body. Status 0 closes the
    /// connection without an answer, after reading the request.
    routes: HashMap<(String, String), (u16, Value)>,
    /// The `defaults` of `/v1/info`.
    defaults: Value,
    /// What each connection to a stream route gets, in turn: the lines of
    /// its body. A connection after the last gets nothing, and ends.
    streams: HashMap<String, VecDeque<Vec<String>>>,
    /// What a label refresh answers, by session.
    labels: HashMap<String, Value>,
    listing: Vec<u8>,
    etag: u64,
    listing_gate: Option<ResponseGate>,
    down: bool,
    hang: bool,
    drop_puts: bool,
    delay: Duration,
    ping_every: Option<Duration>,
    sessions: HashMap<String, Journal>,
    controllers: HashMap<String, String>,
    faults: VecDeque<Fault>,
    event_gates: HashMap<String, VecDeque<ResponseGate>>,
    live_gates: HashMap<String, VecDeque<ResponseGate>>,
    blobs: HashMap<(String, String), Vec<u8>>,
    images: HashMap<(String, String), WorkspaceImage>,
    image_gates: HashMap<(String, String), ResponseGate>,
    blob_gates: HashMap<(String, String), ResponseGate>,
    dir_gates: HashMap<(String, String), ResponseGate>,
    route_gates: HashMap<String, ResponseGate>,
    seen: Vec<Seen>,
    /// Raised to end every open event stream.
    kill: u64,
}

struct Shared {
    state: Mutex<State>,
    /// Counts what changed, so streams look at the state again.
    changed: watch::Sender<u64>,
    /// opt-in request/lifetime hints, separate from journal changes.
    activity: watch::Sender<u64>,
    connections: AtomicUsize,
    streams: AtomicUsize,
    most_streams: AtomicUsize,
    hung: AtomicUsize,
}

pub struct FakeServer {
    shared: Arc<Shared>,
    path: PathBuf,
    runtime: Option<Runtime>,
    _dir: tempfile::TempDir,
}

fn time() -> &'static str {
    "2026-10-18T10:00:00Z"
}

impl FakeServer {
    /// Starts a server named `name` in a new temporary directory.
    pub fn start(name: &str) -> Self {
        Self::new(name, true)
    }

    /// A read-only TCP fixture on hosts without Unix socket support.
    pub fn start_loopback(name: &str) -> (Self, std::net::SocketAddr) {
        let server = Self::new(name, false);
        let address = server.listen_loopback_read_only();
        (server, address)
    }

    fn new(name: &str, listen_unix: bool) -> Self {
        // a short path: unix socket paths are limited to about 100 bytes.
        let dir = tempfile::Builder::new()
            .prefix("evl")
            .tempdir_in("/tmp")
            .expect("temp dir");
        let path = dir.path().join("s.sock");
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("fake-server")
            .enable_all()
            .build()
            .expect("runtime");
        let (changed, _) = watch::channel(0);
        let (activity, _) = watch::channel(0);
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                api: ev_protocol::API,
                capabilities: vec![ev_protocol::CONDITIONAL_FILE_READ_CAPABILITY.into()],
                name: name.into(),
                machines: Vec::new(),
                models: json!({"models": ["alpha", "beta"], "efforts": ["low", "high"]}),
                sessions_directory: "/srv/ev/sessions".into(),
                labels: HashMap::new(),
                routes: HashMap::new(),
                defaults: json!({}),
                streams: HashMap::new(),
                dirs: HashMap::new(),
                statuses: HashMap::new(),
                files: HashMap::new(),
                file_check_gates: HashMap::new(),
                file_refusals: HashMap::new(),
                listing: b"[]".to_vec(),
                etag: 1,
                listing_gate: None,
                down: false,
                hang: false,
                drop_puts: false,
                delay: Duration::ZERO,
                ping_every: None,
                sessions: HashMap::new(),
                controllers: HashMap::new(),
                faults: VecDeque::new(),
                event_gates: HashMap::new(),
                live_gates: HashMap::new(),
                blobs: HashMap::new(),
                images: HashMap::new(),
                image_gates: HashMap::new(),
                blob_gates: HashMap::new(),
                dir_gates: HashMap::new(),
                route_gates: HashMap::new(),
                seen: Vec::new(),
                kill: 0,
            }),
            changed,
            activity,
            connections: AtomicUsize::new(0),
            streams: AtomicUsize::new(0),
            most_streams: AtomicUsize::new(0),
            hung: AtomicUsize::new(0),
        });
        if listen_unix {
            let listener = {
                let _guard = runtime.enter();
                UnixListener::bind(&path).expect("bind")
            };
            let accepting = Arc::clone(&shared);
            runtime.spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        return;
                    };
                    accepting.connections.fetch_add(1, Ordering::SeqCst);
                    if accepting.state.lock().down {
                        drop(stream);
                        continue;
                    }
                    tokio::spawn(connection(Arc::clone(&accepting), stream, false));
                }
            });
        }
        let server = Self {
            shared,
            path,
            runtime: Some(runtime),
            _dir: dir,
        };
        // the server itself is a machine, as the real one lists itself.
        server.set_machines(vec![machine(name, true, None)]);
        server
    }

    /// drive a test barrier on the fixture's existing runtime.
    pub fn block_on<F: Future>(&self, future: F) -> F::Output {
        self.runtime
            .as_ref()
            .expect("server alive")
            .block_on(future)
    }

    /// serve the same fixture on an owned loopback socket, refusing all effects.
    pub fn listen_loopback_read_only(&self) -> std::net::SocketAddr {
        let runtime = self.runtime.as_ref().expect("server alive");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("loopback bind");
        let address = listener.local_addr().expect("loopback address");
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let listener = {
            let _guard = runtime.enter();
            TcpListener::from_std(listener).expect("tokio listener")
        };
        let accepting = Arc::clone(&self.shared);
        runtime.spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                accepting.connections.fetch_add(1, Ordering::SeqCst);
                if accepting.state.lock().down {
                    continue;
                }
                tokio::spawn(connection(Arc::clone(&accepting), stream, true));
            }
        });
        address
    }

    /// observe mutations, then recheck state before waiting for another hint.
    pub fn observe_activity(&self) -> watch::Receiver<u64> {
        self.shared.activity.subscribe()
    }

    /// hold just the next event response of this session, before reading its replay.
    pub fn hold_next_events(&self, id: &str) -> HeldResponse {
        let (entered, observed) = oneshot::channel();
        let (release, held) = oneshot::channel();
        self.shared
            .state
            .lock()
            .event_gates
            .entry(id.into())
            .or_default()
            .push_back(ResponseGate {
                entered,
                release: held,
            });
        HeldResponse {
            entered: observed,
            release,
        }
    }

    /// hold the next successful response after replay flush, before its live frame.
    pub fn hold_next_live(&self, id: &str) -> HeldResponse {
        let (entered, observed) = oneshot::channel();
        let (release, held) = oneshot::channel();
        self.shared
            .state
            .lock()
            .live_gates
            .entry(id.into())
            .or_default()
            .push_back(ResponseGate {
                entered,
                release: held,
            });
        HeldResponse {
            entered: observed,
            release,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn change(&self) {
        self.shared.changed.send_modify(|n| *n += 1);
    }

    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let out = f(&mut self.shared.state.lock());
        self.change();
        out
    }

    /// The capabilities `/v1/info` reports.
    pub fn set_capabilities(&self, capabilities: &[&str]) {
        self.shared.state.lock().capabilities =
            capabilities.iter().map(|s| (*s).to_owned()).collect();
    }

    /// The API version `/v1/info` reports.
    pub fn set_api(&self, api: u32) {
        self.with(|s| s.api = api);
    }

    /// The machines `/v1/machines` lists.
    pub fn set_machines(&self, machines: Vec<Value>) {
        self.with(|s| s.machines = machines);
    }

    /// The body `/v1/models` answers.
    /// What the server reports as its sessions directory (empty: none).
    pub fn set_sessions_directory(&self, directory: &str) {
        self.with(|s| s.sessions_directory = directory.into());
    }

    /// What listing the directory `path` of `id`'s workspace answers.
    pub fn set_dir(&self, id: &str, path: &str, listing: Value) {
        self.with(|s| {
            s.dirs.insert((id.into(), path.into()), listing);
        });
    }

    /// Holds the next workspace folder listing before sending its reply.
    pub fn hold_next_dir(&self, id: &str, path: &str) -> HeldResponse {
        let (entered, observed) = oneshot::channel();
        let (release, held) = oneshot::channel();
        let old = self.shared.state.lock().dir_gates.insert(
            (id.into(), path.into()),
            ResponseGate {
                entered,
                release: held,
            },
        );
        assert!(old.is_none(), "the folder is already held");
        HeldResponse {
            entered: observed,
            release,
        }
    }

    /// What the git status of the directory `path` of `id` answers.
    pub fn set_dir_status(&self, id: &str, path: &str, status: Value) {
        self.with(|s| {
            s.statuses.insert((id.into(), path.into()), status);
        });
    }

    /// The text of the file `path` of `id`'s workspace and its version.
    pub fn set_file(&self, id: &str, path: &str, content: &str, version: &str) {
        self.with(|s| {
            s.files
                .insert((id.into(), path.into()), (content.into(), version.into()));
        });
    }

    /// Holds the next conditional read after capturing the file it will return.
    pub fn hold_next_file_check(&self, id: &str, path: &str) -> HeldResponse {
        let (entered, observed) = oneshot::channel();
        let (release, held) = oneshot::channel();
        let old = self.shared.state.lock().file_check_gates.insert(
            (id.into(), path.into()),
            ResponseGate {
                entered,
                release: held,
            },
        );
        assert!(old.is_none(), "the file check is already held");
        HeldResponse {
            entered: observed,
            release,
        }
    }

    /// The text and version of a file now.
    pub fn file(&self, id: &str, path: &str) -> Option<(String, String)> {
        self.with(|s| s.files.get(&(id.to_owned(), path.to_owned())).cloned())
    }

    /// Makes reading the file `path` of `id` fail with this status, code
    /// and words, as the server does for a file that is not text.
    pub fn refuse_file(&self, id: &str, path: &str, status: u16, code: &str, text: &str) {
        self.with(|s| {
            s.file_refusals
                .insert((id.into(), path.into()), (status, code.into(), text.into()));
        });
    }

    /// The `defaults` `/v1/info` answers: what a session starts with.
    pub fn set_defaults(&self, defaults: Value) {
        self.with(|s| s.defaults = defaults);
    }

    /// What `method` `path` (no query) answers: a status and a JSON body.
    pub fn set_git_hub_repository(&self, body: Value) {
        self.set_route("POST", "/v1/git/review#github", 200, body);
    }

    pub fn set_route(&self, method: &str, path: &str, status: u16, body: Value) {
        self.with(|s| {
            s.routes
                .insert((method.into(), path.into()), (status, body));
        });
    }

    /// Holds the next scripted response on `path` (no query).
    pub fn hold_next_route(&self, path: &str) -> HeldResponse {
        let (entered, observed) = oneshot::channel();
        let (release, held) = oneshot::channel();
        let old = self.shared.state.lock().route_gates.insert(
            path.into(),
            ResponseGate {
                entered,
                release: held,
            },
        );
        assert!(old.is_none());
        HeldResponse {
            entered: observed,
            release,
        }
    }

    /// Queues what the next connection to `path` (no query) gets as its
    /// body, one record a line, before the server ends it.
    pub fn push_stream(&self, path: &str, lines: &[Value]) {
        let lines = lines.iter().map(Value::to_string).collect();
        self.with(|s| s.streams.entry(path.into()).or_default().push_back(lines));
    }

    /// What a label refresh of `id` answers.
    pub fn set_label(&self, id: &str, label: Value) {
        self.with(|s| {
            s.labels.insert(id.into(), label);
        });
    }

    pub fn set_models(&self, models: Value) {
        self.with(|s| s.models = models);
    }

    /// Lists `sessions` (entries of the listing) under a new entity tag.
    pub fn set_sessions(&self, sessions: &[Value]) {
        let body = serde_json::to_vec(sessions).expect("listing");
        self.set_listing_raw(body);
    }

    /// Holds the next listing after fixing its response body and tag.
    pub fn hold_next_listing(&self) -> HeldResponse {
        let (entered, observed) = oneshot::channel();
        let (release, held) = oneshot::channel();
        let old = self.shared.state.lock().listing_gate.replace(ResponseGate {
            entered,
            release: held,
        });
        assert!(old.is_none(), "the listing is already held");
        HeldResponse {
            entered: observed,
            release,
        }
    }

    /// Lists a body that is already encoded, under a new entity tag.
    pub fn set_listing_raw(&self, body: Vec<u8>) {
        self.with(|s| {
            s.listing = body;
            s.etag += 1;
        });
    }

    /// Accepts connections and closes them at once: a machine that does
    /// not answer.
    pub fn set_down(&self, down: bool) {
        self.with(|s| s.down = down);
    }

    /// Reads every PUT and closes the connection without answering it: a
    /// write that may have happened, as a cut connection leaves it.
    pub fn set_drop_puts(&self, drop: bool) {
        self.with(|s| s.drop_puts = drop);
    }

    /// Accepts connections and never answers.
    pub fn set_hang(&self, hang: bool) {
        self.with(|s| s.hang = hang);
    }

    /// Ends every open event stream abruptly, as a lost connection does.
    pub fn drop_streams(&self) {
        self.with(|s| s.kill += 1);
    }

    /// Requests that arrived while the server hung and are still open.
    pub fn hung(&self) -> usize {
        self.shared.hung.load(Ordering::SeqCst)
    }

    /// Waits this long before each response head.
    pub fn set_delay(&self, delay: Duration) {
        self.with(|s| s.delay = delay);
    }

    /// Sends a `ping` frame on every open stream this often.
    pub fn set_ping_every(&self, every: Option<Duration>) {
        self.with(|s| s.ping_every = every);
    }

    /// Makes `id` a session whose journal is `lines`, one record each.
    /// Makes the server hold `bytes` as blob `reference` of session `id`.
    pub fn set_blob(&self, id: &str, reference: &str, bytes: &[u8]) {
        self.with(|s| {
            s.blobs
                .insert((id.to_owned(), reference.to_owned()), bytes.to_vec());
        });
    }

    pub fn hold_next_blob(&self, id: &str, reference: &str) -> HeldResponse {
        let (entered, observed) = oneshot::channel();
        let (release, held) = oneshot::channel();
        let old = self.shared.state.lock().blob_gates.insert(
            (id.into(), reference.into()),
            ResponseGate {
                entered,
                release: held,
            },
        );
        assert!(old.is_none(), "the blob is already held");
        HeldResponse {
            entered: observed,
            release,
        }
    }

    /// A raster reply, with only the legacy route when `root` is absent.
    pub fn set_image(&self, id: &str, path: &str, root: Option<&str>, bytes: &[u8]) {
        self.with(|s| {
            s.images.insert(
                (id.into(), path.into()),
                WorkspaceImage {
                    root: root.map(str::to_owned),
                    bytes: bytes.to_vec(),
                },
            );
        });
    }

    pub fn hold_next_image(&self, id: &str, path: &str) -> HeldResponse {
        let (entered, observed) = oneshot::channel();
        let (release, held) = oneshot::channel();
        let old = self.shared.state.lock().image_gates.insert(
            (id.into(), path.into()),
            ResponseGate {
                entered,
                release: held,
            },
        );
        assert!(old.is_none(), "the image is already held");
        HeldResponse {
            entered: observed,
            release,
        }
    }

    pub fn set_journal(&self, id: &str, lines: Vec<String>) {
        self.with(|s| {
            let journal = s.sessions.entry(id.into()).or_default();
            journal.lines = lines;
            journal.hidden = false;
        });
    }

    /// Makes `id` a session with the records of fixture `name`.
    pub fn set_fixture(&self, id: &str, name: &str) -> usize {
        let lines = fixture(name);
        let count = lines.len();
        self.set_journal(id, lines);
        count
    }

    /// Appends a persisted record to `id`'s journal and sends it to its
    /// open streams.
    pub fn push(&self, id: &str, line: &str) {
        self.with(|s| {
            s.sessions
                .entry(id.into())
                .or_default()
                .lines
                .push(line.into());
        });
    }

    /// Sends a transient frame to the open streams of `id`.
    pub fn push_frame(&self, id: &str, line: &str) {
        self.with(|s| {
            s.sessions
                .entry(id.into())
                .or_default()
                .frames
                .push(line.into());
        });
    }

    /// Scripts what the next connections to `id`'s stream get, in turn.
    pub fn script(&self, id: &str, attempts: impl IntoIterator<Item = Attempt>) {
        self.with(|s| {
            s.sessions
                .entry(id.into())
                .or_default()
                .attempts
                .extend(attempts);
        });
    }

    /// Hides `id`: it answers `404` until it is set again.
    pub fn hide(&self, id: &str, hidden: bool) {
        self.with(|s| s.sessions.entry(id.into()).or_default().hidden = hidden);
    }

    /// Scripts what the next commands get, in turn.
    pub fn fault(&self, faults: impl IntoIterator<Item = Fault>) {
        self.with(|s| s.faults.extend(faults));
    }

    /// Sets who controls `id`.
    pub fn set_controller(&self, id: &str, client: &str) {
        self.with(|s| {
            s.controllers.insert(id.into(), client.into());
        });
    }

    pub fn controller(&self, id: &str) -> String {
        self.shared
            .state
            .lock()
            .controllers
            .get(id)
            .cloned()
            .unwrap_or_default()
    }

    /// Every connection accepted so far.
    pub fn connections(&self) -> usize {
        self.shared.connections.load(Ordering::SeqCst)
    }

    /// Event streams open now.
    pub fn open_streams(&self) -> usize {
        self.shared.streams.load(Ordering::SeqCst)
    }

    /// The most event streams open at once.
    pub fn most_streams(&self) -> usize {
        self.shared.most_streams.load(Ordering::SeqCst)
    }

    /// The requests seen so far.
    pub fn seen(&self) -> Vec<Seen> {
        self.shared.state.lock().seen.clone()
    }

    /// The requests seen for a method and a path prefix.
    pub fn seen_where(&self, method: &str, prefix: &str) -> Vec<Seen> {
        self.seen()
            .into_iter()
            .filter(|s| s.method == method && s.path.starts_with(prefix))
            .collect()
    }

    /// The commands (`type` of each body) posted to `id`.
    pub fn commands(&self, id: &str) -> Vec<Value> {
        self.seen_where("POST", &format!("/v1/sessions/{id}/commands"))
            .into_iter()
            .map(|s| s.body)
            .collect()
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(1));
        }
    }
}

/// An entry of `/v1/machines`. A machine other than the server itself is
/// reached through the Unix socket `unix`, which the client accepts only
/// for names that start with `ssh:`.
pub fn machine(name: &str, this: bool, unix: Option<&Path>) -> Value {
    json!({
        "name": name,
        "self": this,
        "online": true,
        "url": "",
        "unix": unix.map(|p| p.display().to_string()).unwrap_or_default(),
    })
}

/// An entry of `/v1/sessions`.
pub fn session(id: &str, title: &str, status: &str, updated: &str) -> Value {
    json!({"id": id, "cwd": "/w", "title": title, "status": status, "updated": updated})
}

/// The records of a fixture of ev-protocol, one line each.
pub fn fixture(name: &str) -> Vec<String> {
    let path = format!(
        "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{path}: {e}"))
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_owned)
        .collect()
}

struct Request {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

async fn read_request(stream: &mut dyn Wire) -> io::Result<Request> {
    let mut buf = Vec::new();
    let end = loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        let mut chunk = [0u8; 4096];
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let mut lines = head.lines();
    let first = lines.next().unwrap_or_default();
    let mut parts = first.split(' ');
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    let headers: HashMap<String, String> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
        .collect();
    let length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = buf[end..].to_vec();
    while body.len() < length {
        let mut chunk = [0u8; 4096];
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Ok(Request {
        method,
        path,
        headers,
        body,
    })
}

async fn respond(
    stream: &mut dyn Wire,
    status: u16,
    extra: &[(&str, String)],
    body: &[u8],
) -> io::Result<()> {
    let reason = match status {
        200 => "OK",
        304 => "Not Modified",
        404 => "Not Found",
        409 => "Conflict",
        _ => "Error",
    };
    let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
    for (name, value) in extra {
        let _ = write!(head, "{name}: {value}\r\n");
    }
    if status != 304 {
        let _ = write!(head, "Content-Length: {}\r\n", body.len());
    }
    head.push_str("Connection: close\r\n\r\n");
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.shutdown().await
}

async fn refuse(stream: &mut dyn Wire, status: u16, code: &str, text: &str) -> io::Result<()> {
    let body = serde_json::to_vec(&json!({"error": text, "code": code})).expect("error");
    respond(
        stream,
        status,
        &[("Content-Type", "application/json".into())],
        &body,
    )
    .await
}

async fn connection(shared: Arc<Shared>, mut stream: impl Wire, read_only: bool) {
    let Ok(request) = read_request(&mut stream).await else {
        return;
    };
    let (delay, hang, drop_put) = {
        let mut state = shared.state.lock();
        let seen = Seen {
            method: request.method.clone(),
            path: request.path.clone(),
            client: request
                .headers
                .get("x-ev-client")
                .cloned()
                .unwrap_or_default(),
            if_none_match: request.headers.get("if-none-match").cloned(),
            body: serde_json::from_slice(&request.body).unwrap_or(Value::Null),
            raw: request.body.clone(),
            content_type: request
                .headers
                .get("content-type")
                .cloned()
                .unwrap_or_default(),
            chunked: request.headers.contains_key("transfer-encoding"),
        };
        state.seen.push(seen);
        (
            state.delay,
            state.hang,
            state.drop_puts && request.method == "PUT",
        )
    };
    activity(&shared);
    if read_only && request.method != "GET" {
        let _ = refuse(
            &mut stream,
            403,
            "read_only",
            "this fixture refuses effects",
        )
        .await;
        return;
    }
    if drop_put {
        return;
    }
    if hang {
        // never answers; the client's close ends it.
        shared.hung.fetch_add(1, Ordering::SeqCst);
        let mut sink = [0u8; 64];
        while stream.read(&mut sink).await.is_ok_and(|n| n > 0) {}
        shared.hung.fetch_sub(1, Ordering::SeqCst);
        return;
    }
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    let scripted = scripted_response(&shared, &request);
    let streamed = {
        let path = request.path.split('?').next().unwrap_or_default();
        let mut state = shared.state.lock();
        state
            .streams
            .get_mut(path)
            .map(|queue| queue.pop_front().unwrap_or_default())
    };
    if let Some(lines) = streamed {
        let mut body = lines.join("\n");
        body.push('\n');
        let kind = [("Content-Type", "application/x-ndjson".to_owned())];
        let _ = respond(&mut stream, 200, &kind, body.as_bytes()).await;
        return;
    }
    if let Some((status, body)) = scripted {
        if !release_scripted_response(&shared, &request.path).await {
            return;
        }
        if status == 0 {
            // the answer is lost: the request was read, nothing comes back
            return;
        }
        let json_type = [("Content-Type", "application/json".to_owned())];
        let _ = if status == 200 {
            respond(&mut stream, 200, &json_type, body.to_string().as_bytes()).await
        } else {
            // a body with its own `error` and `code` is the real error's shape
            let (code, text) = match (body["code"].as_str(), body["error"].as_str()) {
                (Some(code), Some(text)) => (code.to_owned(), text.to_owned()),
                _ => ("refused".to_owned(), body.to_string()),
            };
            refuse(&mut stream, status, &code, &text).await
        };
        return;
    }
    let _ = route(&shared, &mut stream, &request).await;
}

fn scripted_response(shared: &Shared, request: &Request) -> Option<(u16, Value)> {
    let path = request.path.split('?').next().unwrap_or_default();
    let path = if path == "/v1/git/review"
        && serde_json::from_slice::<Value>(&request.body)
            .is_ok_and(|body| body["operation"]["kind"] == "git_hub_repository")
    {
        "/v1/git/review#github"
    } else {
        path
    };
    let mut scripted = shared
        .state
        .lock()
        .routes
        .get(&(request.method.clone(), path.to_owned()))
        .cloned()?;
    // an answer about a write names the id its client chose
    if scripted.1["id"] == "<asked>" {
        let asked: Value = serde_json::from_slice(&request.body).unwrap_or_default();
        scripted.1["id"] = asked["id"].clone();
    }
    Some(scripted)
}

async fn release_scripted_response(shared: &Shared, target: &str) -> bool {
    let path = target.split('?').next().unwrap_or_default();
    let gate = shared.state.lock().route_gates.remove(path);
    if let Some(gate) = gate {
        let _ = gate.entered.send(());
        gate.release.await.is_ok()
    } else {
        true
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "keep fake HTTP routes in one dispatch match"
)]
async fn route(shared: &Arc<Shared>, stream: &mut dyn Wire, request: &Request) -> io::Result<()> {
    let (path, query) = request
        .path
        .split_once('?')
        .unwrap_or((request.path.as_str(), ""));
    let json_type = [("Content-Type", "application/json".to_owned())];
    match (request.method.as_str(), path) {
        ("GET", "/v1/info") => {
            let body = {
                let state = shared.state.lock();
                json!({"api": state.api, "name": state.name, "build": "fake",
                    "sessions_directory": state.sessions_directory,
                    "defaults": state.defaults, "capabilities": state.capabilities})
            };
            respond(stream, 200, &json_type, body.to_string().as_bytes()).await
        }
        ("GET", "/v1/machines") => {
            let body = Value::Array(shared.state.lock().machines.clone());
            respond(stream, 200, &json_type, body.to_string().as_bytes()).await
        }
        ("GET", "/v1/models") => {
            let body = shared.state.lock().models.clone();
            respond(stream, 200, &json_type, body.to_string().as_bytes()).await
        }
        ("GET", "/v1/sessions") => {
            let (tag, body, gate) = {
                let mut state = shared.state.lock();
                (
                    format!("\"{}\"", state.etag),
                    state.listing.clone(),
                    state.listing_gate.take(),
                )
            };
            if let Some(ResponseGate { entered, release }) = gate {
                let _ = entered.send(());
                let _ = release.await;
            }
            if request.headers.get("if-none-match") == Some(&tag) {
                return respond(stream, 304, &[("ETag", tag)], b"").await;
            }
            respond(
                stream,
                200,
                &[("Content-Type", "application/json".into()), ("ETag", tag)],
                &body,
            )
            .await
        }
        (method, path) => {
            let Some(rest) = path.strip_prefix("/v1/sessions/") else {
                return refuse(stream, 404, "not_found", "no such route").await;
            };
            let (id, tail) = rest.split_once('/').unwrap_or((rest, ""));
            match (method, tail) {
                ("GET", "events") => {
                    let after = query
                        .split('&')
                        .find_map(|p| p.strip_prefix("after="))
                        .and_then(|v| v.parse::<usize>().ok())
                        .unwrap_or(0);
                    events(shared, stream, id, after).await
                }
                ("POST", "commands") => command(shared, stream, id, request).await,
                ("GET", route @ ("files" | "files/status")) => {
                    files_route(shared, stream, (id, route), query).await
                }
                ("GET" | "PUT", "file") => file_route(shared, stream, id, request, query).await,
                ("GET", "image" | "document/image") => {
                    image_route(shared, stream, id, query, tail == "document/image").await
                }
                ("POST", "label") => label_route(shared, stream, id).await,
                ("POST", "blobs") => upload_route(shared, stream, id, request).await,
                ("POST", tail) if tail.starts_with("incarnations/") && tail.ends_with("/blobs") => {
                    let expected = tail
                        .trim_start_matches("incarnations/")
                        .trim_end_matches("/blobs");
                    let matches = {
                        let state = shared.state.lock();
                        state
                            .sessions
                            .get(id)
                            .and_then(|journal| journal.lines.first())
                            .and_then(|line| serde_json::from_str::<Value>(line).ok())
                            .and_then(|event| {
                                event["session"]["incarnation"].as_str().map(str::to_owned)
                            })
                            .is_some_and(|incarnation| incarnation == expected)
                    };
                    if matches {
                        upload_route(shared, stream, id, request).await
                    } else {
                        refuse(stream, 409, "conflict", "session incarnation changed").await
                    }
                }
                ("GET", blob) if blob.starts_with("blobs/") => {
                    let key = (id.to_owned(), blob["blobs/".len()..].to_owned());
                    let (bytes, gate) = {
                        let mut state = shared.state.lock();
                        (
                            state.blobs.get(&key).cloned(),
                            state.blob_gates.remove(&key),
                        )
                    };
                    if let Some(gate) = gate {
                        let _ = gate.entered.send(());
                        if gate.release.await.is_err() {
                            return Ok(());
                        }
                    }
                    match bytes {
                        Some(bytes) => {
                            respond(
                                stream,
                                200,
                                &[("Content-Type", "application/octet-stream".into())],
                                &bytes,
                            )
                            .await
                        }
                        None => refuse(stream, 404, "not_found", "no such blob").await,
                    }
                }
                _ => refuse(stream, 404, "not_found", "no such route").await,
            }
        }
    }
}

async fn image_route(
    shared: &Arc<Shared>,
    stream: &mut dyn Wire,
    id: &str,
    query: &str,
    scoped: bool,
) -> io::Result<()> {
    let value = |key: &str| {
        query
            .split('&')
            .filter_map(|parameter| parameter.split_once('='))
            .find_map(|(name, value)| (name == key).then(|| percent_decoded(value)))
    };
    let key = (id.to_owned(), value("path").unwrap_or_default());
    let (image, gate) = {
        let mut state = shared.state.lock();
        (
            state.images.get(&key).cloned(),
            state.image_gates.remove(&key),
        )
    };
    if let Some(gate) = gate {
        let _ = gate.entered.send(());
        if gate.release.await.is_err() {
            return Ok(());
        }
    }
    let Some(image) = image else {
        return refuse(stream, 404, "not_found", "no such image").await;
    };
    if scoped {
        let Some(root) = image.root else {
            return refuse(stream, 404, "not_found", "no such route").await;
        };
        if value("expected_root").as_deref() != Some(root.as_str()) {
            return refuse(stream, 409, "conflict", "The image workspace changed").await;
        }
    }
    let headers = [("Content-Type", "application/octet-stream".into())];
    respond(stream, 200, &headers, &image.bytes).await
}

/// A file's text for a read, or a save that checks the version.
async fn file_route(
    shared: &Arc<Shared>,
    stream: &mut dyn Wire,
    id: &str,
    request: &Request,
    query: &str,
) -> io::Result<()> {
    let json_type = [("Content-Type", "application/json".to_owned())];
    let wanted = query
        .split('&')
        .find_map(|p| p.strip_prefix("path="))
        .map(percent_decoded)
        .unwrap_or_default();
    if request.method == "GET" {
        let known = query
            .split('&')
            .find_map(|p| p.strip_prefix("known_version="))
            .map(percent_decoded);
        let (file, refusal, gate) = {
            let mut state = shared.state.lock();
            let key = (id.to_owned(), wanted.clone());
            (
                state.files.get(&key).cloned(),
                state.file_refusals.get(&key).cloned(),
                known
                    .as_ref()
                    .and_then(|_| state.file_check_gates.remove(&key)),
            )
        };
        if let Some(gate) = gate {
            let _ = gate.entered.send(());
            if gate.release.await.is_err() {
                return Ok(());
            }
        }
        if let Some((status, code, text)) = refusal {
            return refuse(stream, status, &code, &text).await;
        }
        return match file {
            Some((_, version)) if known.as_ref() == Some(&version) => {
                respond(stream, 200, &json_type, b"null").await
            }
            Some((content, version)) => {
                let mut body = json!({"path": wanted, "content": content, "version": version});
                if known.is_some() {
                    body["head_version"] = json!(version);
                    body["conditional"] = json!(true);
                }
                respond(stream, 200, &json_type, body.to_string().as_bytes()).await
            }
            None => refuse(stream, 404, "not_found", "no such file or directory").await,
        };
    }
    let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
    let path = body["path"].as_str().unwrap_or_default().to_owned();
    let outcome = {
        let mut state = shared.state.lock();
        let key = (id.to_owned(), path.clone());
        match state.files.get(&key).cloned() {
            None => Err((404, "not_found", "no such file or directory")),
            Some((_, version)) if body["version"].as_str() != Some(version.as_str()) => {
                Err((409, "conflict", "file changed; reload it before saving"))
            }
            Some((_, version)) => {
                let content = body["content"].as_str().unwrap_or_default().to_owned();
                let next = format!("{version}+");
                state.files.insert(key, (content.clone(), next.clone()));
                Ok(json!({"path": path, "content": content, "version": next}))
            }
        }
    };
    match outcome {
        Ok(saved) => respond(stream, 200, &json_type, saved.to_string().as_bytes()).await,
        Err((status, code, text)) => refuse(stream, status, code, text).await,
    }
}

/// A directory's listing, or its git status, as the test set it.
async fn files_route(
    shared: &Arc<Shared>,
    stream: &mut dyn Wire,
    (id, route): (&str, &str),
    query: &str,
) -> io::Result<()> {
    let wanted = query
        .split('&')
        .find_map(|p| p.strip_prefix("path="))
        .map(percent_decoded)
        .unwrap_or_default();
    let (listing, gate) = {
        let mut state = shared.state.lock();
        let key = (id.to_owned(), wanted);
        if route == "files" {
            (state.dirs.get(&key).cloned(), state.dir_gates.remove(&key))
        } else {
            (state.statuses.get(&key).cloned(), None)
        }
    };
    if let Some(gate) = gate {
        let _ = gate.entered.send(());
        if gate.release.await.is_err() {
            return Ok(());
        }
    }
    match listing {
        Some(body) => {
            let json_type = [("Content-Type", "application/json".to_owned())];
            respond(stream, 200, &json_type, body.to_string().as_bytes()).await
        }
        None => refuse(stream, 404, "not_found", "no such directory").await,
    }
}

/// An image upload: it answers the attachment the server would make, or
/// the next scripted refusal.
async fn upload_route(
    shared: &Arc<Shared>,
    stream: &mut dyn Wire,
    id: &str,
    request: &Request,
) -> io::Result<()> {
    let outcome = {
        let mut state = shared.state.lock();
        if !state.sessions.contains_key(id) {
            Err((404, "not_found", "no such session"))
        } else if let Some(Fault::Refuse(status, code)) = state.faults.pop_front() {
            Err((status, code, "scripted refusal"))
        } else {
            Ok(())
        }
    };
    match outcome {
        Ok(()) => {
            let mime = request
                .headers
                .get("content-type")
                .cloned()
                .unwrap_or_default();
            let body = json!({"ref": format!("blob{}", request.body.len()), "name": "",
                "mime": mime, "size": request.body.len(), "width": 8, "height": 6});
            let json_type = [("Content-Type", "application/json".to_owned())];
            respond(stream, 200, &json_type, body.to_string().as_bytes()).await
        }
        Err((status, code, text)) => refuse(stream, status, code, text).await,
    }
}

/// What a label refresh answers.
async fn label_route(shared: &Arc<Shared>, stream: &mut dyn Wire, id: &str) -> io::Result<()> {
    let label = {
        let state = shared.state.lock();
        state.sessions.contains_key(id).then(|| {
            state.labels.get(id).cloned().unwrap_or_else(
                || json!({"title": "Generated", "summary": "S", "state": "working"}),
            )
        })
    };
    match label {
        Some(label) => {
            let json_type = [("Content-Type", "application/json".to_owned())];
            respond(stream, 200, &json_type, label.to_string().as_bytes()).await
        }
        None => refuse(stream, 404, "not_found", "no such session").await,
    }
}

/// `text` with its `%XX` escapes decoded.
fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = |b: u8| char::from(b).to_digit(16);
        match (
            bytes[at],
            bytes.get(at + 1).and_then(|b| hex(*b)),
            bytes.get(at + 2).and_then(|b| hex(*b)),
        ) {
            (b'%', Some(high), Some(low)) => {
                out.push(u8::try_from(high * 16 + low).unwrap_or(b'?'));
                at += 3;
            }
            (byte, ..) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn command(
    shared: &Arc<Shared>,
    stream: &mut dyn Wire,
    id: &str,
    request: &Request,
) -> io::Result<()> {
    let client = request
        .headers
        .get("x-ev-client")
        .cloned()
        .unwrap_or_default();
    let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
    let outcome = {
        let mut state = shared.state.lock();
        if !state.sessions.contains_key(id) || state.sessions[id].hidden {
            Err((404, "not_found", "no such session"))
        } else if body
            .get("expected_incarnation")
            .or_else(|| body["input"].get("expected_incarnation"))
            .is_some_and(|expected| {
                state.sessions[id]
                    .lines
                    .first()
                    .and_then(|line| serde_json::from_str::<Value>(line).ok())
                    .and_then(|event| event["session"]["incarnation"].as_str().map(str::to_owned))
                    .as_deref()
                    != expected.as_str()
            })
        {
            Err((409, "conflict", "session incarnation changed"))
        } else if let Some(fault) = state.faults.pop_front() {
            match fault {
                Fault::Drop => return Ok(()),
                Fault::Refuse(status, code) => Err((status, code, "scripted refusal")),
            }
        } else if body["type"] == "control.claim" {
            state.controllers.insert(id.into(), client);
            Ok(state.sessions[id].lines.len())
        } else if state
            .controllers
            .get(id)
            .is_some_and(|c| !c.is_empty() && *c != client)
        {
            Err((
                409,
                "not_controller",
                "another client controls this session",
            ))
        } else {
            Ok(state.sessions[id].lines.len())
        }
    };
    match outcome {
        Ok(seq) => {
            let answer = if body["type"] == "planning.set" {
                json!({"seq": seq, "lineage": "fake-lineage"})
            } else if body["type"] == "input.submit_plan" {
                json!({"seq": seq, "input": {"id": body["input"]["id"], "seq": seq}, "lineage": body["lineage"]})
            } else if body["type"] == "input.submit" && body.get("expected_incarnation").is_some() {
                json!({"seq": seq, "input": {"id": body["id"], "seq": seq}, "lineage": "fake-lineage"})
            } else {
                json!({"seq": seq})
            };
            respond(
                stream,
                200,
                &[("Content-Type", "application/json".into())],
                answer.to_string().as_bytes(),
            )
            .await
        }
        Err((status, code, text)) => refuse(stream, status, code, text).await,
    }
}

/// One chunk of a chunked body.
async fn chunk(stream: &mut dyn Wire, data: &[u8]) -> io::Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    stream
        .write_all(format!("{:x}\r\n", data.len()).as_bytes())
        .await?;
    stream.write_all(data).await?;
    stream.write_all(b"\r\n").await
}

fn live_frame(controller: &str) -> String {
    json!({
        "time": time(),
        "type": "live",
        "live": {"controller": controller, "status": {"activity": ""}, "text": ""},
    })
    .to_string()
}

fn ping_frame() -> String {
    json!({"time": time(), "type": "ping"}).to_string()
}

fn activity(shared: &Shared) {
    if shared.activity.receiver_count() != 0 {
        shared.activity.send_modify(|generation| *generation += 1);
    }
}

/// gate ownership leaves the state lock before any wait or stream access.
async fn response_gate(
    shared: &Arc<Shared>,
    stream: &mut dyn Wire,
    gate: Option<ResponseGate>,
    kill: u64,
) -> bool {
    let Some(mut gate) = gate else {
        return true;
    };
    let _ = gate.entered.send(());
    let mut changes = shared.changed.subscribe();
    let mut gone = [0u8; 16];
    loop {
        if shared.state.lock().kill != kill {
            return false;
        }
        tokio::select! {
            result = &mut gate.release => return result.is_ok(),
            _ = changes.changed() => {},
            _ = stream.read(&mut gone) => return false,
        }
    }
}

struct OpenStream(Arc<Shared>);

impl OpenStream {
    fn new(shared: &Arc<Shared>) -> Self {
        let now = shared.streams.fetch_add(1, Ordering::SeqCst) + 1;
        shared.most_streams.fetch_max(now, Ordering::SeqCst);
        activity(shared);
        Self(Arc::clone(shared))
    }
}

impl Drop for OpenStream {
    fn drop(&mut self) {
        self.0.streams.fetch_sub(1, Ordering::SeqCst);
        activity(&self.0);
    }
}

#[allow(clippy::too_many_lines)] // one stream's life, read top to bottom.
async fn events(
    shared: &Arc<Shared>,
    stream: &mut dyn Wire,
    id: &str,
    after: usize,
) -> io::Result<()> {
    enum Plan {
        Missing,
        Cursor,
        Stream(Option<usize>),
    }
    let plan = {
        let mut state = shared.state.lock();
        match state.sessions.get_mut(id) {
            None => Plan::Missing,
            Some(journal) if journal.hidden => Plan::Missing,
            Some(journal) => match journal.attempts.pop_front() {
                Some(Attempt::NotFound) => Plan::Missing,
                Some(Attempt::Cursor) => Plan::Cursor,
                _ if after > journal.lines.len() => Plan::Cursor,
                Some(Attempt::DropAfter(n)) => Plan::Stream(Some(n)),
                None => Plan::Stream(None),
            },
        }
    };
    let drop_after = match plan {
        Plan::Missing => return refuse(stream, 404, "not_found", "no such session").await,
        Plan::Cursor => {
            return refuse(
                stream,
                409,
                "cursor",
                "the cursor is past the end of the log",
            )
            .await;
        }
        Plan::Stream(drop_after) => drop_after,
    };
    let _open = OpenStream::new(shared);
    let kill = shared.state.lock().kill;
    let gate = shared
        .state
        .lock()
        .event_gates
        .get_mut(id)
        .and_then(VecDeque::pop_front);
    if !response_gate(shared, stream, gate, kill).await {
        return Ok(());
    }
    stream
        .write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nCache-Control: no-store\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        )
        .await?;
    // the replay, in chunks of at most 64 KiB.
    let (lines, frames_seen, controller) = {
        let state = shared.state.lock();
        let journal = &state.sessions[id];
        (
            journal.lines[after..].to_vec(),
            journal.frames.len(),
            state.controllers.get(id).cloned().unwrap_or_default(),
        )
    };
    let mut sent = after;
    let mut buffer = Vec::new();
    for line in &lines {
        if drop_after.is_some_and(|n| sent - after >= n) {
            chunk(stream, &buffer).await?;
            // an abrupt end: no terminating chunk.
            return Ok(());
        }
        buffer.extend_from_slice(line.as_bytes());
        buffer.push(b'\n');
        sent += 1;
        if buffer.len() >= 64 << 10 {
            chunk(stream, &std::mem::take(&mut buffer)).await?;
        }
    }
    if drop_after.is_some_and(|n| sent - after >= n) {
        chunk(stream, &buffer).await?;
        return Ok(());
    }
    let gate = shared
        .state
        .lock()
        .live_gates
        .get_mut(id)
        .and_then(VecDeque::pop_front);
    if gate.is_some() {
        // only opted-in responses split replay from live. entered follows
        // complete durable chunks, so the test can await their publication.
        chunk(stream, &std::mem::take(&mut buffer)).await?;
        if !response_gate(shared, stream, gate, kill).await {
            return Ok(());
        }
    }
    buffer.extend_from_slice(live_frame(&controller).as_bytes());
    buffer.push(b'\n');
    chunk(stream, &buffer).await?;
    // then live: new records and frames, and pings, until the client goes.
    let mut frames_sent = frames_seen;
    let mut changes = shared.changed.subscribe();
    let (mut reader, mut writer) = tokio::io::split(stream);
    let mut gone = [0u8; 16];
    loop {
        let (lines, frames, ping_every) = {
            let state = shared.state.lock();
            if state.kill != kill {
                return Ok(());
            }
            let journal = &state.sessions[id];
            (
                journal.lines.get(sent..).unwrap_or_default().to_vec(),
                journal.frames[frames_sent..].to_vec(),
                state.ping_every,
            )
        };
        let mut out = Vec::new();
        for line in lines.iter().chain(&frames) {
            out.extend_from_slice(line.as_bytes());
            out.push(b'\n');
        }
        sent += lines.len();
        frames_sent += frames.len();
        if !out.is_empty() {
            writer
                .write_all(format!("{:x}\r\n", out.len()).as_bytes())
                .await?;
            writer.write_all(&out).await?;
            writer.write_all(b"\r\n").await?;
        }
        let tick = async {
            match ping_every {
                Some(every) => tokio::time::sleep(every).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = changes.changed() => {}
            () = tick => {
                let ping = ping_frame() + "\n";
                writer.write_all(format!("{:x}\r\n{ping}\r\n", ping.len()).as_bytes()).await?;
            }
            read = reader.read(&mut gone) => {
                if read.map_or(true, |n| n == 0) {
                    return Ok(());
                }
            }
        }
    }
}
