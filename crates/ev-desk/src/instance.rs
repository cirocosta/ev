//! One viewer per environment, and the handoff from a second launch.
//!
//! Identity: the socket path, the settings path, `CODEX_HOME`, and `HOME`,
//! as the old viewer keyed it. Two launches with the same four values are
//! one instance; any difference makes an independent one. A monitoring
//! window adds its target to the key, so it is an instance of its own and
//! every target has one window.
//!
//! Mechanism:
//!
//! - The owner holds an advisory file lock (`flock`) on
//!   `$EV_STATE/viewer-<key>.lock`, mode 0600, for its whole life. The
//!   kernel drops the lock when the process dies, so a crash cannot leave
//!   it stale. `<key>` is a 64-bit FNV-1a hash of the identity, in hex.
//! - The owner then listens on a Unix socket, `$EV_STATE/viewer-<key>.sock`
//!   (mode 0600). A socket file left by a crashed owner is replaced, but
//!   only after the lock is held, so a live owner's socket is never
//!   touched. When that path is too long for `sun_path` (104 bytes on
//!   macOS) the socket goes to `/tmp/ev-desk-<uid>/<key>.sock` instead; the
//!   directory is created with mode 0700 and refused unless it is a real
//!   directory the user owns and nobody else can enter.
//! - A launch that finds the lock taken is an [`Other`]. It sends one
//!   request line (see [`wire`]) and reads one reply line, all within
//!   [`TIMEOUT`], and then exits.
//!
//! The owner queues requests in a bounded channel ([`Owner::requests`]);
//! a thread forwards them to the UI through a callback ([`Owner::forward`]).
//! A reply means "queued", not "handled".

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::paths::Env;

pub mod wire;

pub use wire::Request;

/// How long a second launch waits for the owner before it reports.
pub const TIMEOUT: Duration = Duration::from_secs(2);

/// How long the owner gives one client for each half of its exchange: the
/// request line, then the reply. An absolute bound, not a per-read one.
const CLIENT: Duration = Duration::from_millis(500);

/// How long [`Owner`]'s drop waits for the listener thread before it
/// leaves the thread to the process exit.
const STOP: Duration = Duration::from_millis(250);

/// How often a blocked read looks at the stop flag.
const POLL: Duration = Duration::from_millis(20);

/// The owner's time limits. The constants are the real ones; tests use
/// smaller ones through [`Instance::acquire_with`].
#[derive(Clone, Copy)]
struct Limits {
    client: Duration,
    stop: Duration,
}

impl Limits {
    const DEFAULT: Self = Self {
        client: CLIENT,
        stop: STOP,
    };
}

/// Requests the owner holds for its window; more get a "busy" reply.
const QUEUE: usize = 64;

/// The longest socket path used in `$EV_STATE`; `sun_path` is 104 bytes
/// on macOS, with the terminating NUL.
const SOCKET_PATH_LIMIT: usize = 100;

/// The four values that name an instance, and the target of a monitoring
/// window when it is one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    socket: PathBuf,
    settings: PathBuf,
    codex: PathBuf,
    home: PathBuf,
    isolated: bool,
    local: bool,
    monitor: Option<String>,
}

impl Identity {
    /// The identity of paths; each is made absolute and its aliases are
    /// resolved, also when the file does not exist yet.
    pub fn new(socket: &Path, settings: &Path, codex: &Path, home: &Path) -> io::Result<Self> {
        Ok(Self {
            socket: resolve(socket)?,
            settings: resolve(settings)?,
            codex: resolve(codex)?,
            home: resolve(home)?,
            isolated: false,
            local: false,
            monitor: None,
        })
    }

    /// The identity of an environment.
    pub fn from_env(env: &Env) -> io::Result<Self> {
        let paths = env.paths();
        Self::new(&paths.socket, &paths.settings, &env.codex, &env.home)
    }

    pub(crate) fn isolated(mut self) -> Self {
        self.isolated = true;
        self
    }

    pub(crate) fn local(mut self) -> Self {
        self.local = true;
        self
    }

    /// The instance of the window that reads `target`: one per target, and
    /// none of them the workbench's. The target is hashed here, not on the
    /// wire, and it names no path this process resolves.
    #[must_use]
    pub fn monitor(&self, target: &crate::monitor::Monitor) -> Self {
        Self {
            monitor: Some(target.key_tag()),
            ..self.clone()
        }
    }

    /// A stable name for files, not an authority.
    fn key(&self) -> String {
        let parts = [&self.socket, &self.settings, &self.codex, &self.home];
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for part in parts {
            // a separator no path contains, so "a","bc" differs from "ab","c".
            for byte in part.as_os_str().as_encoded_bytes().iter().chain(&[0]) {
                hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
            }
        }
        // a workbench identity hashes exactly as it always did, so the next
        // launch still finds the viewer that is already running.
        if let Some(tag) = &self.monitor {
            for byte in tag.as_bytes() {
                hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
            }
        }
        match (self.monitor.is_some(), self.isolated, self.local) {
            (true, _, _) => format!("m-{hash:016x}"),
            (false, _, true) => format!("l-{hash:016x}"),
            (false, true, false) => format!("v2-{hash:016x}"),
            (false, false, false) => format!("{hash:016x}"),
        }
    }

    fn state(&self) -> io::Result<&Path> {
        self.socket
            .parent()
            .ok_or_else(|| io::Error::other("the socket path has no directory"))
    }
}

fn resolve(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    if let Ok(real) = path.canonicalize() {
        return Ok(real);
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => Ok(resolve(parent)?.join(name)),
        _ => Ok(path),
    }
}

/// Why the instance cannot be set up.
#[derive(Debug)]
pub enum Error {
    /// A file operation failed.
    Io {
        /// The file or directory involved.
        path: PathBuf,
        /// What the system said.
        source: io::Error,
    },
    /// A path is not what a private endpoint needs.
    Unsafe {
        /// The file or directory involved.
        path: PathBuf,
        /// What is wrong with it.
        why: &'static str,
    },
}

impl Error {
    fn io(path: &Path) -> impl FnOnce(io::Error) -> Self + '_ {
        move |source| Self::Io {
            path: path.to_owned(),
            source,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(out, "{}: {source}", path.display()),
            Self::Unsafe { path, why } => write!(out, "{}: {why}", path.display()),
        }
    }
}

impl std::error::Error for Error {}

/// What [`Instance::acquire`] found.
pub enum Role {
    /// No viewer runs for this identity: this process is it.
    Owner(Owner),
    /// A viewer runs: hand it the request.
    Other(Other),
}

/// Entry point of the module.
pub struct Instance;

impl Instance {
    /// Finds a running owner without starting or preparing an instance.
    #[cfg(target_os = "macos")]
    pub(crate) fn running(identity: &Identity) -> Result<Option<Other>, Error> {
        let state = identity.state().map_err(Error::io(&identity.socket))?;
        let key = identity.key();
        let lock_path = state.join(format!("viewer-{key}.lock"));
        let lock = match OpenOptions::new().read(true).write(true).open(&lock_path) {
            Ok(lock) => lock,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(Error::io(&lock_path)(error)),
        };
        match lock.try_lock() {
            Ok(()) => Ok(None),
            Err(fs::TryLockError::WouldBlock) => {
                let uid = lock.metadata().map_err(Error::io(&lock_path))?.uid();
                socket_path(state, &key, uid).map(|socket| Some(Other { socket }))
            }
            Err(fs::TryLockError::Error(source)) => Err(Error::io(&lock_path)(source)),
        }
    }

    /// Takes the instance's lock, or finds that another process has it.
    pub fn acquire(identity: &Identity) -> Result<Role, Error> {
        Self::acquire_with(identity, Limits::DEFAULT)
    }

    fn acquire_with(identity: &Identity, limits: Limits) -> Result<Role, Error> {
        let state = identity.state().map_err(|_| Error::Unsafe {
            path: identity.socket.clone(),
            why: "the socket path has no directory",
        })?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(state)
            .map_err(Error::io(state))?;
        let key = identity.key();
        let lock_path = state.join(format!("viewer-{key}.lock"));
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&lock_path)
            .map_err(Error::io(&lock_path))?;
        let uid = lock.metadata().map_err(Error::io(&lock_path))?.uid();
        let socket = socket_path(state, &key, uid)?;
        match lock.try_lock() {
            Ok(()) => Owner::start(lock, socket, limits).map(Role::Owner),
            Err(fs::TryLockError::WouldBlock) => Ok(Role::Other(Other { socket })),
            Err(fs::TryLockError::Error(source)) => Err(Error::io(&lock_path)(source)),
        }
    }
}

/// Where the socket lives: in the state directory, or when that path is
/// too long, in a private directory under `/tmp`.
fn socket_path(state: &Path, key: &str, uid: u32) -> Result<PathBuf, Error> {
    let near = state.join(format!("viewer-{key}.sock"));
    if near.as_os_str().len() < SOCKET_PATH_LIMIT {
        return Ok(near);
    }
    fallback_socket_path(PathBuf::from(format!("/tmp/ev-desk-{uid}")), key, uid)
}

fn fallback_socket_path(directory: PathBuf, key: &str, uid: u32) -> Result<PathBuf, Error> {
    match fs::DirBuilder::new().mode(0o700).create(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(Error::io(&directory)(error)),
    }
    let meta = fs::symlink_metadata(&directory).map_err(Error::io(&directory))?;
    let why = if !meta.is_dir() {
        Some("not a real directory")
    } else if meta.uid() != uid {
        Some("owned by another user")
    } else if meta.permissions().mode() & 0o077 != 0 {
        Some("readable by others; remove it or chmod 700")
    } else {
        None
    };
    match why {
        Some(why) => Err(Error::Unsafe {
            path: directory,
            why,
        }),
        None => Ok(directory.join(format!("{key}.sock"))),
    }
}

/// The viewer that owns the instance. Dropping it stops the listener,
/// removes the socket, and then releases the lock.
pub struct Owner {
    requests: Option<Receiver<Request>>,
    socket: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// Disconnects when the listener thread ends; nothing is sent on it.
    ended: Receiver<()>,
    limits: Limits,
    // closed last: field order drops it after `Drop::drop` ran.
    _lock: File,
}

impl Owner {
    fn start(lock: File, socket: PathBuf, limits: Limits) -> Result<Self, Error> {
        // the lock is ours, so a socket file here belongs to a dead owner.
        match fs::symlink_metadata(&socket) {
            Ok(meta) if meta.file_type().is_socket() => {
                fs::remove_file(&socket).map_err(Error::io(&socket))?;
            }
            Ok(_) => {
                return Err(Error::Unsafe {
                    path: socket,
                    why: "exists and is not a socket",
                });
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(Error::io(&socket)(error)),
        }
        let listener = UnixListener::bind(&socket).map_err(Error::io(&socket))?;
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))
            .map_err(Error::io(&socket))?;
        let (queue, requests) = mpsc::sync_channel(QUEUE);
        let stop = Arc::new(AtomicBool::new(false));
        let (ending, ended) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("instance-listener".into())
            .spawn({
                let stop = Arc::clone(&stop);
                move || {
                    serve(&listener, &queue, &stop, limits.client);
                    drop(ending);
                }
            })
            .map_err(Error::io(&socket))?;
        Ok(Self {
            requests: Some(requests),
            socket,
            stop,
            thread: Some(thread),
            ended,
            limits,
            _lock: lock,
        })
    }

    /// The socket this owner listens on.
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// The queue of requests from second launches; `None` after the first
    /// call. It disconnects when the owner is dropped.
    pub fn requests(&mut self) -> Option<Receiver<Request>> {
        self.requests.take()
    }

    /// Starts a thread that calls `deliver` for each request, in order,
    /// until the owner is dropped. `deliver` hops to the UI thread.
    pub fn forward(
        &mut self,
        mut deliver: impl FnMut(Request) + Send + 'static,
    ) -> io::Result<JoinHandle<()>> {
        let requests = self
            .requests()
            .ok_or_else(|| io::Error::other("the requests are already taken"))?;
        std::thread::Builder::new()
            .name("instance-forward".into())
            .spawn(move || {
                while let Ok(request) = requests.recv() {
                    deliver(request);
                }
            })
    }
}

impl Drop for Owner {
    /// Stops the listener within `Limits::stop`, whatever a client does.
    /// The flag cuts a client in progress short and a connection wakes
    /// `accept`. A thread still running when the limit passes is detached,
    /// so the application's exit never waits for it.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // `connect` can block when the backlog is full, so it runs apart.
        let socket = self.socket.clone();
        let _ = std::thread::Builder::new()
            .name("instance-wake".into())
            .spawn(move || drop(UnixStream::connect(socket)));
        if let Err(mpsc::RecvTimeoutError::Disconnected) = self.ended.recv_timeout(self.limits.stop)
            && let Some(thread) = self.thread.take()
        {
            let _ = thread.join();
        }
        let _ = fs::remove_file(&self.socket);
    }
}

/// The listener thread: one client at a time, each bounded by `client`.
fn serve(
    listener: &UnixListener,
    queue: &SyncSender<Request>,
    stop: &AtomicBool,
    client: Duration,
) {
    for stream in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        match stream {
            Ok(stream) => {
                // a client that fails or stalls costs only itself.
                let _ = answer(&stream, queue, stop, client);
            }
            // a failed accept, such as no descriptors left, must not spin.
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// One half of an exchange with a client under one absolute deadline. Each
/// read and write sets the socket timeout to what is left of it, in slices
/// of [`POLL`] so that the stop flag is seen. A client that trickles bytes
/// gets no more time than a silent one.
struct Bounded<'a> {
    stream: &'a UnixStream,
    deadline: Instant,
    stop: &'a AtomicBool,
}

impl Bounded<'_> {
    fn slice(&self) -> io::Result<Duration> {
        if self.stop.load(Ordering::SeqCst) {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "the viewer is closing",
            ));
        }
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .map(|left| left.min(POLL))
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "the client took too long"))
    }
}

fn retry(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

impl io::Read for Bounded<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            self.stream.set_read_timeout(Some(self.slice()?))?;
            match (&mut &*self.stream).read(buf) {
                Err(error) if retry(&error) => {}
                done => return done,
            }
        }
    }
}

impl io::Write for Bounded<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        loop {
            self.stream.set_write_timeout(Some(self.slice()?))?;
            match (&mut &*self.stream).write(buf) {
                Err(error) if retry(&error) => {}
                done => return done,
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn answer(
    stream: &UnixStream,
    queue: &SyncSender<Request>,
    stop: &AtomicBool,
    client: Duration,
) -> io::Result<()> {
    // the request line and the reply each get the whole budget.
    let bounded = || Bounded {
        stream,
        deadline: Instant::now() + client,
        stop,
    };
    let reply = match wire::read_line(bounded()).map(|line| wire::parse_request(&line)) {
        Ok(Ok(request)) => {
            #[cfg(feature = "probe")]
            if let Request::Open { session } | Request::OpenLocal { session } = &request {
                crate::ops::mark(ev_live::trace::Hop::OpenReceived, session);
            }
            match queue.try_send(request) {
                Ok(()) => wire::Reply::ok(),
                Err(TrySendError::Full(_)) => wire::Reply::error("the viewer is busy"),
                Err(TrySendError::Disconnected(_)) => wire::Reply::error("the viewer is closing"),
            }
        }
        Ok(Err(why)) => wire::Reply::error(why),
        Err(error) => wire::Reply::error(format!("bad request: {error}")),
    };
    wire::write_line(&mut bounded(), &reply)
}

/// A viewer other than this process owns the instance.
pub struct Other {
    socket: PathBuf,
}

/// Why a handoff failed.
#[derive(Debug)]
pub enum SendError {
    /// The owner did not answer within [`TIMEOUT`].
    Timeout(PathBuf),
    /// The socket could not be used.
    Io {
        /// The socket.
        path: PathBuf,
        /// What the system said.
        source: io::Error,
    },
    /// The owner answered with an error.
    Rejected(String),
    /// The owner's reply was not a reply.
    Protocol(String),
}

impl fmt::Display for SendError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout(path) => write!(
                out,
                "the running viewer did not answer on {} within {} s; quit it and start again",
                path.display(),
                TIMEOUT.as_secs()
            ),
            Self::Io { path, source } => {
                write!(
                    out,
                    "cannot reach the running viewer at {}: {source}",
                    path.display()
                )
            }
            Self::Rejected(why) => write!(out, "the running viewer refused the request: {why}"),
            Self::Protocol(why) => write!(out, "the running viewer sent a bad reply: {why}"),
        }
    }
}

impl std::error::Error for SendError {}

impl Other {
    /// The socket of the running viewer.
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Hands `request` to the running viewer and waits for its reply, for
    /// at most [`TIMEOUT`] in all. The exchange runs on its own thread so
    /// that even a `connect` that blocks cannot hold the launcher longer.
    pub fn send(&self, request: Request) -> Result<(), SendError> {
        let socket = self.socket.clone();
        let (done, result) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("instance-handoff".into())
            .spawn({
                let socket = socket.clone();
                move || {
                    let _ = done.send(exchange(&socket, request, Instant::now() + TIMEOUT));
                }
            });
        if let Err(source) = spawned {
            return Err(SendError::Io {
                path: socket,
                source,
            });
        }
        result
            .recv_timeout(TIMEOUT)
            .unwrap_or(Err(SendError::Timeout(socket)))
    }
}

fn exchange(socket: &Path, request: Request, deadline: Instant) -> Result<(), SendError> {
    let fail = |source| SendError::Io {
        path: socket.to_owned(),
        source,
    };
    let left = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or_else(|| SendError::Timeout(socket.to_owned()))
    };
    // the owner holds the lock a moment before it listens: retry until then.
    let mut stream = loop {
        match UnixStream::connect(socket) {
            Ok(stream) => break stream,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                left()?;
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => return Err(fail(error)),
        }
    };
    // both before the write: once the owner has answered and closed, macOS
    // refuses to set an option (EINVAL). a refusal is not fatal, as the
    // caller's own deadline still bounds the exchange.
    let budget = left()?;
    let _ = stream.set_write_timeout(Some(budget));
    let _ = stream.set_read_timeout(Some(budget));
    wire::write_line(
        &mut stream,
        &wire::Envelope {
            v: wire::VERSION,
            request,
        },
    )
    .map_err(fail)?;
    let line = wire::read_line(&stream).map_err(|error| match error.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => {
            SendError::Timeout(socket.to_owned())
        }
        io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof => {
            SendError::Protocol(error.to_string())
        }
        _ => fail(error),
    })?;
    let reply: wire::Reply =
        serde_json::from_str(&line).map_err(|error| SendError::Protocol(error.to_string()))?;
    if reply.ok {
        Ok(())
    } else {
        Err(SendError::Rejected(reply.error.unwrap_or_default()))
    }
}

#[cfg(test)]
mod tests;
