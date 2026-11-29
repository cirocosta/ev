//! Core tools run somewhere else, such as inside a session's pod, over one
//! line-delimited JSON stream. [`serve`] runs where the files are; [`Remote`]
//! is the session's side, which sends each call and waits for its result.
//! Calls run concurrently; a call ends with exactly one result, even when the
//! connection is lost.
use crate::{Result, Returns, ToolError, ToolResult, ToolSet, codemode, lock, shell};
use ev_protocol::Facts;
use ev_protocol::model::ToolCall;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{BufRead, Read as _, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

/// The tools a [`Runner`] executes; the rest stay with the session.
pub const CORE: &[&str] = &[
    "shell",
    "experiment",
    "read_file",
    "write_file",
    "edit_file",
    "glob_files",
    "grep_files",
];

/// How long a cancelled call may take to stop before the connection is
/// abandoned.
const CANCEL_WAIT: Duration = Duration::from_secs(10);

/// Executes core tool calls for a [`ToolSet`].
pub trait Runner: Send + Sync {
    fn run(
        &self,
        call: &ToolCall,
        cancelled: &AtomicBool,
        returns: Returns,
    ) -> Result<(ToolResult, codemode::Data)>;
    /// The background processes the runner keeps.
    fn shells(&self) -> Vec<shell::Info>;
    /// How many of [`Runner::shells`] still run.
    fn running_shells(&self) -> usize {
        self.shells().iter().filter(|shell| shell.running).count()
    }
    /// The background processes as the worker reports them now, or `None`
    /// when asking would need a new connection.
    fn current_shells(&self) -> Option<Vec<shell::Info>> {
        Some(self.shells())
    }
    /// Keep `id` from naming a new shell, as recovery does for recorded ones.
    fn reserve_shell_id(&self, id: &str);
    fn close(&self);
    /// Get ready for a first call ahead of it, where getting ready is slow.
    fn warm(&self) {}
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Request {
    Call {
        id: u64,
        call: ToolCall,
        #[serde(default)]
        structured: bool,
    },
    Cancel {
        id: u64,
    },
    Shells {
        id: u64,
    },
    Reserve {
        shell: String,
    },
    /// Stop every shell, as before the workspace is copied out.
    Stop {
        id: u64,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Reply {
    Result {
        id: u64,
        text: String,
        #[serde(default)]
        failed: bool,
        #[serde(default)]
        facts: Option<Box<Facts>>,
        #[serde(default)]
        data: codemode::Data,
    },
    Shells {
        id: u64,
        shells: Vec<shell::Info>,
    },
    Stopped {
        id: u64,
    },
}

/// Serve calls from `input` until it ends, writing results to `output`.
/// Ending the input interrupts running calls and stops the shells.
#[cfg(test)]
fn serve(tools: ToolSet, input: impl BufRead, output: impl Write + Send + 'static) {
    let tools = Arc::new(tools);
    serve_connection(&tools, input, output);
    tools.close();
}

/// Serve one connection at a time on a Unix socket, keeping the tools and
/// their shells across connections, so a session reconnecting after its
/// server restarts finds its processes still running. Runs until killed.
pub fn serve_socket(tools: ToolSet, path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::net::UnixListener;
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    let tools = Arc::new(tools);
    for stream in listener.incoming() {
        let stream = stream?;
        let reader = std::io::BufReader::new(stream.try_clone()?);
        // a new connection supersedes the old one, as after a lost link.
        let tools = tools.clone();
        std::thread::spawn(move || serve_connection(&tools, reader, stream));
    }
    Ok(())
}

/// Relay standard input and output to the worker's socket, which is how the
/// session reaches a worker through `kubectl exec`.
pub fn relay(path: &std::path::Path) -> std::io::Result<()> {
    relay_with(path, std::io::stdin(), std::io::stdout())
}

fn relay_with(
    path: &std::path::Path,
    mut input: impl std::io::Read + Send + 'static,
    mut output: impl Write,
) -> std::io::Result<()> {
    use std::os::unix::net::UnixStream;
    let mut stream = UnixStream::connect(path)?;
    let mut reader = stream.try_clone()?;
    let upstream = std::thread::spawn(move || {
        let _ = forward(&mut input, &mut stream);
        let _ = stream.shutdown(std::net::Shutdown::Write);
    });
    forward(&mut reader, &mut output)?;
    drop(upstream);
    Ok(())
}

/// Copy as data arrives. `std::io::copy` may splice in large blocks and hold
/// a reply until more follows, which a request/reply stream never sends.
fn forward(from: &mut impl std::io::Read, to: &mut impl Write) -> std::io::Result<()> {
    let mut buffer = vec![0; 64 << 10];
    loop {
        match from.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(count) => {
                to.write_all(&buffer[..count])?;
                to.flush()?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// Serve one connection; its end interrupts its running calls.
fn serve_connection(
    tools: &Arc<ToolSet>,
    input: impl BufRead,
    output: impl Write + Send + 'static,
) {
    let output = Arc::new(Mutex::new(output));
    let running: Arc<Mutex<HashMap<u64, Arc<AtomicBool>>>> = Arc::default();
    let send = {
        let output = output.clone();
        move |reply: &Reply| {
            let mut line = serde_json::to_vec(reply).unwrap_or_default();
            line.push(b'\n');
            let mut output = lock(&output);
            let _ = output.write_all(&line).and_then(|()| output.flush());
        }
    };
    for line in bounded_lines(input) {
        let Ok(request) = serde_json::from_str::<Request>(&line) else {
            continue;
        };
        match request {
            Request::Call {
                id,
                call,
                structured,
            } => {
                let cancelled = Arc::new(AtomicBool::new(false));
                lock(&running).insert(id, cancelled.clone());
                let (tools, running, send) = (tools.clone(), running.clone(), send.clone());
                std::thread::spawn(move || {
                    let (result, data) = if structured {
                        tools.execute_structured(&call, &cancelled)
                    } else {
                        (tools.execute(&call, &cancelled), codemode::Data::FromText)
                    };
                    lock(&running).remove(&id);
                    send(&Reply::Result {
                        id,
                        text: result.text,
                        failed: result.failed,
                        facts: result.facts.map(Box::new),
                        data,
                    });
                });
            }
            Request::Cancel { id } => {
                if let Some(cancelled) = lock(&running).get(&id) {
                    cancelled.store(true, Ordering::Release);
                }
            }
            Request::Shells { id } => send(&Reply::Shells {
                id,
                shells: tools.shells.list(),
            }),
            Request::Reserve { shell } => tools.reserve_shell_id(&shell),
            Request::Stop { id } => {
                tools.shells.close();
                send(&Reply::Stopped { id });
            }
        }
    }
    for cancelled in lock(&running).values() {
        cancelled.store(true, Ordering::Release);
    }
}

/// One connection to a worker: its output, its input, and whatever keeps it
/// alive, such as the child process that relays it.
pub struct Link {
    pub reader: Box<dyn BufRead + Send>,
    pub writer: Box<dyn Write + Send>,
    pub guard: Box<dyn Send>,
}

/// The calls waiting on a connection; `None` once it ended, so a call that
/// arrives late fails instead of waiting forever.
type Pending = Arc<Mutex<Option<HashMap<u64, mpsc::Sender<Reply>>>>>;

struct Connection {
    writer: Mutex<Box<dyn Write + Send>>,
    pending: Pending,
    generation: u64,
    _guard: Mutex<Box<dyn Send>>,
}

impl Connection {
    fn alive(&self) -> bool {
        lock(&self.pending).is_some()
    }

    fn send(&self, request: &Request) -> std::io::Result<()> {
        let mut writer = lock(&self.writer);
        write_line(&mut **writer, request)
    }

    fn end(&self) {
        lock(&self.pending).take();
    }
}

/// How long a shell listing may take before it is given up.
const LISTING_WAIT: Duration = Duration::from_secs(5);

/// The session's side of a worker. It connects on first use and again after
/// the connection is lost; the worker keeps its shells across connections.
pub struct Remote {
    connect: Box<dyn Fn() -> std::io::Result<Link> + Send + Sync>,
    /// Connects ahead of a first call when that needs no other work; `None`
    /// when it would.
    warm: Option<Box<dyn Fn() -> std::io::Result<Option<Link>> + Send + Sync>>,
    /// The root of the paths the worker may report on, and the same
    /// directory on the server; facts naming other paths are dropped.
    root: Option<(std::path::PathBuf, std::path::PathBuf)>,
    connection: Mutex<Option<Arc<Connection>>>,
    /// Serializes connecting, which can be slow, without blocking calls on
    /// a live connection.
    opening: Mutex<()>,
    reserved: Mutex<Vec<String>>,
    /// The worker's shells as of the last shell call, so listing sessions
    /// never waits on the worker.
    shells: Mutex<Vec<shell::Info>>,
    next: AtomicU64,
}

impl Remote {
    pub fn new(connect: impl Fn() -> std::io::Result<Link> + Send + Sync + 'static) -> Self {
        Self {
            connect: Box::new(connect),
            warm: None,
            root: None,
            connection: Mutex::new(None),
            opening: Mutex::new(()),
            reserved: Mutex::new(Vec::new()),
            shells: Mutex::new(Vec::new()),
            next: AtomicU64::new(1),
        }
    }

    /// Connect with `warm` when warmed, ahead of a first call; it answers
    /// `None` when connecting needs more than a connection, such as
    /// starting a pod again, which only a call should cause.
    #[must_use]
    pub fn with_warm(
        mut self,
        warm: impl Fn() -> std::io::Result<Option<Link>> + Send + Sync + 'static,
    ) -> Self {
        self.warm = Some(Box::new(warm));
        self
    }

    /// Connect now when there is no connection and warming can make one;
    /// a call meanwhile waits for it rather than connecting again.
    pub fn warm(&self) {
        let Some(warm) = &self.warm else { return };
        if self.current().is_some() {
            return;
        }
        let _opening = lock(&self.opening);
        if self.current().is_some() {
            return;
        }
        if let Ok(Some(link)) = warm()
            && let Ok(connection) = self.open_link(link)
        {
            *lock(&self.connection) = Some(Arc::new(connection));
            lock(&self.shells).clear();
        }
    }

    /// Trust the worker's facts only about files below `instance`, its
    /// workspace, as for a worker in a pod whose code could claim anything,
    /// and name each by its path below `server`, where the session keeps
    /// the same files; the same directory keeps the worker's paths.
    #[must_use]
    pub fn mapped(
        mut self,
        instance: impl Into<std::path::PathBuf>,
        server: impl Into<std::path::PathBuf>,
    ) -> Self {
        self.root = Some((instance.into(), server.into()));
        self
    }

    /// Keep what a worker may say about its own tool call: no memory, plan
    /// or subagent facts, and files only below the root, named by their
    /// server paths.
    fn sanitize(&self, facts: Option<Box<Facts>>) -> Option<Facts> {
        let mut facts = *facts?;
        facts.memory = None;
        facts.plan = None;
        facts.subagent = None;
        facts.subagents.clear();
        if let Some((instance, server)) = &self.root {
            let map = |path: &mut String| {
                map_path(instance, server, std::path::Path::new(path))
                    .map(|mapped| *path = mapped)
                    .is_some()
            };
            if facts.edit.as_mut().is_some_and(|edit| !map(&mut edit.path)) {
                facts.edit = None;
            }
            if facts.diff.as_mut().is_some_and(|diff| !map(&mut diff.path)) {
                facts.diff = None;
            }
            if facts.read.as_mut().is_some_and(|read| !map(&mut read.path)) {
                facts.read = None;
            }
            // a test run names files as its runner does, often relative or
            // as packages; only those in the workspace move to the server's.
            for file in facts.tests.iter_mut().flat_map(|tests| &mut tests.files) {
                map(&mut file.file);
                for case in &mut file.cases {
                    map(&mut case.location);
                }
            }
        }
        Some(facts)
    }

    fn current(&self) -> Option<Arc<Connection>> {
        lock(&self.connection)
            .as_ref()
            .filter(|connection| connection.alive())
            .cloned()
    }

    fn connection(&self) -> Result<Arc<Connection>> {
        if let Some(connection) = self.current() {
            return Ok(connection);
        }
        let _opening = lock(&self.opening);
        if let Some(connection) = self.current() {
            return Ok(connection);
        }
        let connection = Arc::new(self.open()?);
        *lock(&self.connection) = Some(connection.clone());
        // another worker, as after a restart, has none of the old shells.
        lock(&self.shells).clear();
        Ok(connection)
    }

    /// Drop `connection` if it is still the current one, as when its worker
    /// stopped answering.
    fn abandon(&self, connection: &Connection) {
        connection.end();
        let mut current = lock(&self.connection);
        if current
            .as_ref()
            .is_some_and(|c| c.generation == connection.generation)
        {
            current.take();
        }
    }

    /// Send `request` and wait for the reply to `id`, or `None` if the
    /// connection ends, the call is cancelled and ignored, or `deadline`
    /// passes first.
    fn exchange(
        &self,
        id: u64,
        request: &Request,
        cancelled: Option<&AtomicBool>,
        deadline: Option<Duration>,
    ) -> Result<Option<Reply>> {
        let connection = self.connection()?;
        self.exchange_on(&connection, id, request, cancelled, deadline)
    }

    fn exchange_on(
        &self,
        connection: &Connection,
        id: u64,
        request: &Request,
        cancelled: Option<&AtomicBool>,
        deadline: Option<Duration>,
    ) -> Result<Option<Reply>> {
        let (sender, receiver) = mpsc::channel();
        match lock(&connection.pending).as_mut() {
            Some(pending) => pending.insert(id, sender),
            None => {
                return Err(ToolError(
                    "the connection to the worker ended before the call was sent; retry it".into(),
                ));
            }
        };
        if let Err(error) = connection.send(request) {
            self.abandon(connection);
            return Err(ToolError(format!(
                "the worker connection was lost before the call was sent: {error}"
            )));
        }
        let started = std::time::Instant::now();
        let mut cancel_sent: Option<std::time::Instant> = None;
        loop {
            match receiver.recv_timeout(Duration::from_millis(50)) {
                Ok(reply) => return Ok(Some(reply)),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(None),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if deadline.is_some_and(|deadline| started.elapsed() > deadline) {
                if let Some(pending) = lock(&connection.pending).as_mut() {
                    pending.remove(&id);
                }
                return Ok(None);
            }
            match cancel_sent {
                None if cancelled.is_some_and(|c| c.load(Ordering::Acquire)) => {
                    cancel_sent = Some(std::time::Instant::now());
                    let _ = connection.send(&Request::Cancel { id });
                }
                // a worker that ignores cancellation must not hold the turn.
                Some(sent) if sent.elapsed() > CANCEL_WAIT => {
                    self.abandon(connection);
                    return Ok(None);
                }
                _ => {}
            }
        }
    }

    fn open(&self) -> Result<Connection> {
        let link = (self.connect)()
            .map_err(|error| ToolError(format!("cannot reach the worker: {error}")))?;
        self.open_link(link)
    }

    fn open_link(&self, link: Link) -> Result<Connection> {
        let pending: Pending = Arc::new(Mutex::new(Some(HashMap::new())));
        {
            let pending = pending.clone();
            let reader = link.reader;
            std::thread::spawn(move || {
                for line in bounded_lines(reader) {
                    let Ok(reply) = serde_json::from_str::<Reply>(&line) else {
                        continue;
                    };
                    let id = match &reply {
                        Reply::Result { id, .. }
                        | Reply::Shells { id, .. }
                        | Reply::Stopped { id } => *id,
                    };
                    let sender = lock(&pending).as_mut().and_then(|p| p.remove(&id));
                    if let Some(sender) = sender {
                        let _ = sender.send(reply);
                    }
                }
                // dropping every waiting sender tells their calls it ended.
                lock(&pending).take();
            });
        }
        let connection = Connection {
            writer: Mutex::new(link.writer),
            pending,
            generation: self.next.fetch_add(1, Ordering::Relaxed),
            _guard: Mutex::new(link.guard),
        };
        for shell in lock(&self.reserved).iter() {
            connection
                .send(&Request::Reserve {
                    shell: shell.clone(),
                })
                .map_err(|error| ToolError(format!("cannot reach the worker: {error}")))?;
        }
        Ok(connection)
    }
}

impl Runner for Remote {
    fn run(
        &self,
        call: &ToolCall,
        cancelled: &AtomicBool,
        returns: Returns,
    ) -> Result<(ToolResult, codemode::Data)> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let request = Request::Call {
            id,
            call: call.clone(),
            structured: returns == Returns::Data,
        };
        let reply = self.exchange(id, &request, Some(cancelled), None);
        if matches!(call.name.as_str(), "shell" | "experiment") {
            let id = self.next.fetch_add(1, Ordering::Relaxed);
            let listing = self.exchange(
                id,
                &Request::Shells { id },
                Some(cancelled),
                Some(LISTING_WAIT),
            );
            if let Ok(Some(Reply::Shells { shells, .. })) = listing {
                *lock(&self.shells) = shells;
            }
        }
        match reply? {
            Some(Reply::Result {
                text,
                failed,
                facts,
                data,
                ..
            }) => Ok((
                ToolResult {
                    text,
                    failed,
                    facts: self.sanitize(facts),
                    ..ToolResult::default()
                },
                data,
            )),
            Some(_) => Err(ToolError("the worker answered out of turn".into())),
            None => Err(ToolError(
                "the connection to the worker was lost; the call may have run, and its shells keep running there"
                    .into(),
            )),
        }
    }

    fn shells(&self) -> Vec<shell::Info> {
        lock(&self.shells).clone()
    }

    fn running_shells(&self) -> usize {
        lock(&self.shells)
            .iter()
            .filter(|shell| shell.running)
            .count()
    }

    fn current_shells(&self) -> Option<Vec<shell::Info>> {
        let connection = self.current()?;
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let request = Request::Shells { id };
        match self.exchange_on(&connection, id, &request, None, Some(LISTING_WAIT)) {
            Ok(Some(Reply::Shells { shells, .. })) => {
                lock(&self.shells).clone_from(&shells);
                Some(shells)
            }
            _ => None,
        }
    }

    fn reserve_shell_id(&self, id: &str) {
        lock(&self.reserved).push(id.to_owned());
        if let Some(connection) = self.current() {
            let _ = connection.send(&Request::Reserve {
                shell: id.to_owned(),
            });
        }
    }

    fn close(&self) {
        // the worker and its shells keep running; only this link ends.
        if let Some(connection) = lock(&self.connection).take() {
            connection.end();
        }
        lock(&self.shells).clear();
    }
    fn warm(&self) {
        Remote::warm(self);
    }
}

/// Ask the worker on `path` to stop its shells, as before its workspace is
/// copied out, so nothing writes to the files being read.
pub fn stop(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::net::UnixStream;
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    write_line(&mut stream, &Request::Stop { id: 0 })?;
    let mut line = String::new();
    std::io::BufReader::new(stream).read_line(&mut line)?;
    match serde_json::from_str::<Reply>(&line) {
        Ok(Reply::Stopped { .. }) => Ok(()),
        _ => Err(std::io::Error::other("the worker did not stop its shells")),
    }
}

/// Lines of at most 16 MiB; a longer line ends the stream, since nothing
/// either side sends is that large.
fn bounded_lines(mut input: impl BufRead) -> impl Iterator<Item = String> {
    std::iter::from_fn(move || {
        let mut line = Vec::new();
        match (&mut input).take(16 << 20).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) if !line.ends_with(b"\n") => None,
            Ok(_) => String::from_utf8(line).ok(),
        }
    })
}

/// The path on the server of `path`, a path below `instance` in a worker's
/// instance, as the same path below `server`; `None` for any other path.
pub(crate) fn map_path(
    instance: &std::path::Path,
    server: &std::path::Path,
    path: &std::path::Path,
) -> Option<String> {
    if !inside(instance, path) {
        return None;
    }
    // the same directory keeps the path as the worker wrote it.
    if instance == server {
        return path.to_str().map(str::to_owned);
    }
    // rebuilt from its parts, a path below cannot replace the server's.
    let mut mapped = server.to_path_buf();
    for component in path.strip_prefix(instance).ok()?.components() {
        match component {
            std::path::Component::Normal(part) => mapped.push(part),
            std::path::Component::CurDir => {}
            _ => return None,
        }
    }
    mapped.to_str().map(str::to_owned)
}

/// Whether `path` is `root` or below it, by its components.
pub fn inside(root: &std::path::Path, path: &std::path::Path) -> bool {
    path.is_absolute()
        && path.starts_with(root)
        && !path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
}

fn write_line(writer: &mut (impl Write + ?Sized), request: &Request) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(request)?;
    line.push(b'\n');
    writer.write_all(&line)?;
    writer.flush()
}

#[cfg(test)]
mod tests;
