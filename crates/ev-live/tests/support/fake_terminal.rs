//! A fake ev server's terminal routes, for tests: HTTP/1.1 and WebSocket
//! on a Unix socket in a temporary directory, built on tokio, scripted
//! by the test. It speaks what `ev-client`'s terminal API speaks
//! (crates/ev-client/src/terminal.rs, docs/http-api-routes.md):
//!
//! - `POST /v1/terminals?appearance=dark|light`: body `{id, session, size}`;
//!   answers `{id, session, cwd, exited}`.
//! - `GET /v1/terminals/{id}`: the same, or `404 not_found`.
//! - `DELETE /v1/terminals/{id}`: `200`, or the scripted fault.
//! - `GET /v1/terminals/{id}/attach`: a WebSocket. The server sends the
//!   frames the test pushes (`send`) and records every command it gets.
//!
//! Every HTTP response closes its connection.

#![allow(dead_code)] // each test file uses part of it.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ev_protocol::terminal::{Command, Frame};
use futures_util::{SinkExt, StreamExt};
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::runtime::{Builder, Runtime};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

/// What the next request of a method gets instead of the ordinary answer.
#[derive(Clone, Debug)]
pub enum Fault {
    /// The connection closes without an answer.
    Drop,
    /// An error with this status, code and text.
    Refuse(u16, &'static str, &'static str),
}

/// A request the server saw.
#[derive(Clone, Debug)]
pub struct Seen {
    pub method: String,
    pub path: String,
    pub body: Value,
}

enum Out {
    Frame(Frame),
    Close,
}

struct Term {
    session: String,
    cwd: String,
    exited: bool,
    /// The outboxes of the open attachments.
    attachments: Vec<mpsc::UnboundedSender<Out>>,
    attached_total: usize,
    commands: Vec<Command>,
}

#[derive(Default)]
struct State {
    terminals: HashMap<String, Term>,
    seen: Vec<Seen>,
    faults: VecDeque<(&'static str, Fault)>,
    open_sockets: usize,
}

pub struct FakeTerminals {
    state: Arc<Mutex<State>>,
    path: PathBuf,
    runtime: Option<Runtime>,
    _dir: tempfile::TempDir,
}

impl FakeTerminals {
    pub fn start() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("evt")
            .tempdir_in("/tmp")
            .expect("temp dir");
        let path = dir.path().join("s.sock");
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("fake-terminals")
            .enable_all()
            .build()
            .expect("runtime");
        let state = Arc::new(Mutex::new(State::default()));
        let listener = {
            let _enter = runtime.enter();
            UnixListener::bind(&path).expect("bind")
        };
        let shared = Arc::clone(&state);
        runtime.spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(connection(Arc::clone(&shared), stream));
            }
        });
        Self {
            state,
            path,
            runtime: Some(runtime),
            _dir: dir,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Makes a terminal exist, as if an earlier viewer had started it.
    pub fn add(&self, id: &str, session: &str, cwd: &str) {
        self.state.lock().terminals.insert(
            id.to_owned(),
            Term {
                session: session.to_owned(),
                cwd: cwd.to_owned(),
                exited: false,
                attachments: Vec::new(),
                attached_total: 0,
                commands: Vec::new(),
            },
        );
    }

    pub fn exists(&self, id: &str) -> bool {
        self.state.lock().terminals.contains_key(id)
    }

    /// The next request of `method` (`POST`, `GET`, `DELETE`) fails.
    pub fn fault(&self, method: &'static str, faults: impl IntoIterator<Item = Fault>) {
        let mut state = self.state.lock();
        for fault in faults {
            state.faults.push_back((method, fault));
        }
    }

    /// Sends `frame` to every attachment of terminal `id`.
    pub fn send(&self, id: &str, frame: &Frame) {
        if let Some(term) = self.state.lock().terminals.get(id) {
            for out in &term.attachments {
                let _ = out.send(Out::Frame(frame.clone()));
            }
        }
    }

    /// Closes every attachment of terminal `id`, as a cut link does.
    pub fn drop_attachments(&self, id: &str) {
        if let Some(term) = self.state.lock().terminals.get_mut(id) {
            for out in term.attachments.drain(..) {
                let _ = out.send(Out::Close);
            }
        }
    }

    /// How many attachments the terminal has now.
    pub fn attached(&self, id: &str) -> usize {
        self.state.lock().terminals.get(id).map_or(0, |t| {
            t.attachments.iter().filter(|a| !a.is_closed()).count()
        })
    }

    /// How many attachments the terminal ever had.
    pub fn attachments_total(&self, id: &str) -> usize {
        self.state
            .lock()
            .terminals
            .get(id)
            .map_or(0, |t| t.attached_total)
    }

    /// The commands terminal `id` received, in order.
    pub fn commands(&self, id: &str) -> Vec<Command> {
        self.state
            .lock()
            .terminals
            .get(id)
            .map_or_else(Vec::new, |t| t.commands.clone())
    }

    /// WebSocket connections that are open now.
    pub fn open_sockets(&self) -> usize {
        self.state.lock().open_sockets
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.state.lock().seen.clone()
    }

    pub fn seen_where(&self, method: &str) -> Vec<Seen> {
        self.seen()
            .into_iter()
            .filter(|s| s.method == method)
            .collect()
    }
}

impl Drop for FakeTerminals {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_millis(200));
        }
    }
}

struct Request {
    method: String,
    path: String,
    body: Vec<u8>,
}

/// The body of a request whose head was read.
async fn read_body(stream: &mut UnixStream, head: &str, bytes: Vec<u8>) -> io::Result<Request> {
    let mut lines = head.lines();
    let first = lines.next().unwrap_or_default();
    let mut parts = first.split(' ');
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    let length: usize = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse().ok())
        .unwrap_or(0);
    let start = head.len() + 4;
    let mut body = bytes[start..].to_vec();
    while body.len() < length {
        let mut chunk = [0u8; 4096];
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Ok(Request { method, path, body })
}

async fn respond(stream: &mut UnixStream, status: u16, body: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(body).expect("json");
    let reason = if status == 200 { "OK" } else { "Error" };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(&body).await?;
    stream.shutdown().await
}

async fn refuse(stream: &mut UnixStream, status: u16, code: &str, text: &str) -> io::Result<()> {
    respond(stream, status, &json!({"error": text, "code": code})).await
}

/// A stream that hands back the bytes already read, then the rest, so a
/// WebSocket handshake can read a request this server has looked at.
struct Replay {
    head: Vec<u8>,
    at: usize,
    inner: UnixStream,
}

impl tokio::io::AsyncRead for Replay {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        if self.at < self.head.len() {
            let n = (self.head.len() - self.at).min(buf.remaining());
            let at = self.at;
            buf.put_slice(&self.head[at..at + n]);
            self.at += n;
            return std::task::Poll::Ready(Ok(()));
        }
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for Replay {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        data: &[u8],
    ) -> std::task::Poll<io::Result<usize>> {
        std::pin::Pin::new(&mut self.inner).poll_write(cx, data)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Reads a request head and returns it with the bytes read.
async fn read_head(stream: &mut UnixStream) -> io::Result<(String, Vec<u8>)> {
    let mut buf = Vec::new();
    loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..at]).into_owned();
            return Ok((head, buf));
        }
        let mut chunk = [0u8; 4096];
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn take_fault(state: &Mutex<State>, method: &str) -> Option<Fault> {
    let mut state = state.lock();
    let at = state.faults.iter().position(|(m, _)| *m == method)?;
    state.faults.remove(at).map(|(_, f)| f)
}

fn id_of(path: &str) -> String {
    path.trim_start_matches("/v1/terminals/")
        .split(['/', '?'])
        .next()
        .unwrap_or_default()
        .to_owned()
}

async fn connection(state: Arc<Mutex<State>>, mut stream: UnixStream) {
    // an attach is a WebSocket upgrade; everything else is plain HTTP
    let Ok((head, bytes)) = read_head(&mut stream).await else {
        return;
    };
    let mut parts = head.lines().next().unwrap_or_default().split(' ');
    let (method, path) = (
        parts.next().unwrap_or_default().to_owned(),
        parts.next().unwrap_or_default().to_owned(),
    );
    if method == "GET" && path.contains("/attach") {
        state.lock().seen.push(Seen {
            method: "ATTACH".into(),
            path: path.clone(),
            body: Value::Null,
        });
        let id = id_of(&path);
        if !state.lock().terminals.contains_key(&id) {
            let _ = refuse(&mut stream, 404, "not_found", "terminal no longer exists").await;
            return;
        }
        let replay = Replay {
            head: bytes,
            at: 0,
            inner: stream,
        };
        attach(state, replay, id).await;
        return;
    }
    let Ok(request) = read_body(&mut stream, &head, bytes).await else {
        return;
    };
    let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
    state.lock().seen.push(Seen {
        method: request.method.clone(),
        path: request.path.clone(),
        body: body.clone(),
    });
    match take_fault(&state, &request.method) {
        Some(Fault::Drop) => return,
        Some(Fault::Refuse(status, code, text)) => {
            let _ = refuse(&mut stream, status, code, text).await;
            return;
        }
        None => {}
    }
    let info = |id: &str, t: &Term| json!({"id": id, "session": t.session, "cwd": t.cwd, "exited": t.exited});
    let _ = match (request.method.as_str(), request.path.as_str()) {
        ("POST", p) if p.starts_with("/v1/terminals") => {
            let id = body["id"].as_str().unwrap_or_default().to_owned();
            let session = body["session"].as_str().unwrap_or_default().to_owned();
            let cwd = format!("/work/{session}");
            let term = Term {
                session,
                cwd,
                exited: false,
                attachments: Vec::new(),
                attached_total: 0,
                commands: Vec::new(),
            };
            let answer = info(&id, &term);
            state.lock().terminals.insert(id, term);
            respond(&mut stream, 200, &answer).await
        }
        ("GET", p) => {
            let id = id_of(p);
            let answer = state.lock().terminals.get(&id).map(|t| info(&id, t));
            match answer {
                Some(answer) => respond(&mut stream, 200, &answer).await,
                None => {
                    refuse(
                        &mut stream,
                        404,
                        "not_found",
                        "terminal no longer exists; the server may have restarted; no replacement was created",
                    )
                    .await
                }
            }
        }
        ("DELETE", p) => {
            let id = id_of(p);
            if let Some(term) = state.lock().terminals.remove(&id) {
                for out in term.attachments {
                    let _ = out.send(Out::Close);
                }
            }
            respond(&mut stream, 200, &json!({})).await
        }
        _ => refuse(&mut stream, 404, "not_found", "no such route").await,
    };
}

async fn attach(state: Arc<Mutex<State>>, stream: Replay, id: String) {
    let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
        return;
    };
    let (mut writer, mut reader) = ws.split();
    let (outbox, mut frames) = mpsc::unbounded_channel::<Out>();
    {
        let mut guard = state.lock();
        guard.open_sockets += 1;
        let Some(term) = guard.terminals.get_mut(&id) else {
            return;
        };
        term.attachments.push(outbox);
        term.attached_total += 1;
    }
    let reading = Arc::clone(&state);
    let read_id = id.clone();
    let read = async move {
        while let Some(Ok(message)) = reader.next().await {
            if let Message::Binary(bytes) = message
                && let Ok(command) = Command::decode(&bytes)
                && let Some(term) = reading.lock().terminals.get_mut(&read_id)
            {
                term.commands.push(command);
            }
        }
    };
    let write = async {
        while let Some(out) = frames.recv().await {
            match out {
                Out::Frame(frame) => {
                    let Ok(bytes) = frame.encode() else { continue };
                    if writer.send(Message::Binary(bytes.into())).await.is_err() {
                        break;
                    }
                }
                Out::Close => {
                    let _ = writer.send(Message::Close(None)).await;
                    break;
                }
            }
        }
    };
    tokio::select! {
        () = read => {}
        () = write => {}
    }
    state.lock().open_sockets -= 1;
}
