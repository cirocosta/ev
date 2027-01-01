//! Host-user terminal resources, independent of their WebSocket attachments.
mod owner;
mod projection;
mod pty;

use crate::{
    ServerError,
    routes::{Call, Pending, Reply, done, json_response},
};
use axum::{
    body::Body,
    http::{Request, StatusCode},
    response::Response,
};
use ev_protocol::terminal::{self as wire};
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Condvar, Mutex, atomic::Ordering},
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        self, Message,
        protocol::{Role, WebSocketConfig},
    },
};

/// The deflate stream of an attachment that asked for one.
struct Deflate(Option<flate2::Compress>);
impl Deflate {
    fn new(enabled: bool) -> Self {
        Self(enabled.then(|| flate2::Compress::new(flate2::Compression::fast(), false)))
    }
    /// The bytes that carry `frame` on the wire. A failed stream cannot
    /// carry a later frame either, so the attachment ends.
    fn frame(&mut self, frame: Vec<u8>) -> std::io::Result<Vec<u8>> {
        let Some(stream) = &mut self.0 else {
            return Ok(frame);
        };
        let mut output = Vec::with_capacity(frame.len() / 4 + 64);
        crate::gzip::deflate(stream, &frame, flate2::FlushCompress::Sync, &mut output)?;
        Ok(output)
    }
}

struct Resource {
    create: wire::Create,
    info: wire::Info,
    handle: Arc<owner::Handle>,
    task: std::thread::JoinHandle<()>,
}
#[derive(Default)]
struct Registry {
    resources: HashMap<String, Resource>,
    // pin the session incarnation from admission through the owner's join.
    owners: HashMap<String, Arc<ev_session::Session>>,
    starting: HashSet<String>,
    closed: HashSet<String>,
    /// The closed identities with when each closed, oldest first.
    closed_order: std::collections::VecDeque<(std::time::Instant, String)>,
    stopped: bool,
}
/// the most terminals starting, retained or closing at once.
const TERMINALS: usize = 32;
/// the most closed identities remembered, so a delayed creation of one
/// cannot start a shell nobody holds.
const CLOSED: usize = 4096;
/// how long a closed identity fences its creation. No request lives this
/// long, so an older fence guards nothing; kept forever, the fences of a
/// long-lived server ended by refusing every terminal until a restart.
const FENCED: std::time::Duration = std::time::Duration::from_secs(600);
impl Registry {
    /// Whether another identity can be remembered as closed, once the
    /// fences that have served their time are forgotten.
    fn fences(&mut self) -> bool {
        while self.closed.len() >= CLOSED
            && let Some((at, _)) = self.closed_order.front()
            && at.elapsed() >= FENCED
        {
            if let Some((_, id)) = self.closed_order.pop_front() {
                self.closed.remove(&id);
            }
        }
        self.closed.len() < CLOSED
    }
    /// Remembers `id` as closed.
    fn tombstone(&mut self, id: &str) {
        if self.closed.insert(id.to_owned()) {
            self.closed_order
                .push_back((std::time::Instant::now(), id.to_owned()));
        }
    }
    /// A terminal whose shell has exited, to make room for a new one.
    fn exited(&self) -> Option<String> {
        self.resources
            .iter()
            .find(|(_, resource)| resource.handle.exited.load(Ordering::Acquire))
            .map(|(id, _)| id.clone())
    }
}
/// the most attachments at once, across all terminals.
const ATTACHMENTS: usize = 128;

pub(crate) struct Manager {
    registry: Mutex<Registry>,
    started: Condvar,
    pub tasks: tokio_util::task::TaskTracker,
    attachments: Arc<tokio::sync::Semaphore>,
    /// what runs in place of the login shell: tests must not run a profile.
    shell: Option<(String, Vec<String>)>,
}
impl Default for Manager {
    fn default() -> Self {
        Self {
            registry: Mutex::default(),
            started: Condvar::new(),
            tasks: tokio_util::task::TaskTracker::new(),
            attachments: Arc::new(tokio::sync::Semaphore::new(ATTACHMENTS)),
            shell: None,
        }
    }
}
impl Manager {
    /// Starts the terminal `request` names, showing `appearance`. The same
    /// creation sent again gets the first one's answer, whatever appearance
    /// it names: only attachment changes the appearance of a terminal.
    fn create(
        &self,
        request: wire::Create,
        session: &Arc<ev_session::Session>,
        cwd: String,
        appearance: wire::Appearance,
    ) -> Result<wire::Info, ServerError> {
        if !ev_protocol::is_lower_hex(&request.id, 32) || !request.size.valid() {
            return Err(ServerError::invalid(
                "terminal requires a 32-character lowercase hex id and bounded size",
            ));
        }
        if let Some(info) = self.reserve(&request, session)? {
            return Ok(info);
        }
        let started = owner::spawn(
            cwd.clone(),
            request.session.clone(),
            request.size,
            appearance,
            self.shell.clone(),
        );
        let mut registry = self.registry.lock().unwrap();
        let (handle, task) = match started {
            Ok(started) => started,
            Err(error) => {
                self.release(&mut registry, &request.id);
                return Err(error.into());
            }
        };
        if registry.stopped || registry.closed.contains(&request.id) || session.is_closed() {
            drop(registry);
            handle.close();
            let _ = task.join();
            self.release(&mut self.registry.lock().unwrap(), &request.id);
            return Err(ServerError::conflict("terminal closed during creation"));
        }
        registry.starting.remove(&request.id);
        self.started.notify_all();
        let info = wire::Info {
            id: request.id.clone(),
            session: request.session.clone(),
            cwd,
            exited: false,
        };
        registry.resources.insert(
            request.id.clone(),
            Resource {
                create: request,
                info: info.clone(),
                handle,
                task,
            },
        );
        Ok(info)
    }
    /// Hold `request`'s id for `session` while its shell starts, or answer a
    /// creation sent again with the terminal it made.
    fn reserve(
        &self,
        request: &wire::Create,
        session: &Arc<ev_session::Session>,
    ) -> Result<Option<wire::Info>, ServerError> {
        loop {
            let mut registry = self.registry.lock().unwrap();
            // the same creation sent again waits for the first, and gets
            // its answer.
            while registry.starting.contains(&request.id) {
                registry = self.started.wait(registry).unwrap();
            }
            if registry.stopped {
                return Err(ServerError::conflict("terminal service is shutting down"));
            }
            // close and the registry sweep cannot miss a reservation: either
            // the session is closed here or the sweep sees this owner.
            if session.is_closed() {
                return Err(ev_session::SessionError::closed().into());
            }
            if let Some(resource) = registry.resources.get(&request.id) {
                if resource.create != *request
                    || !Arc::ptr_eq(&registry.owners[&request.id], session)
                {
                    return Err(ServerError::conflict(
                        "terminal id already has another creation request",
                    ));
                }
                return Ok(Some(info(resource)));
            }
            if registry.closed.contains(&request.id) || registry.owners.contains_key(&request.id) {
                return Err(ServerError::not_found(
                    "terminal was closed; create a new terminal id",
                ));
            }
            if !registry.fences() {
                return Err(ServerError::conflict("terminal resource limit reached"));
            }
            if registry.owners.len() >= TERMINALS {
                // a shell that exited holds its place until someone closes
                // it; at the limit it gives way to a new terminal.
                let Some(exited) = registry.exited() else {
                    return Err(ServerError::conflict("terminal resource limit reached"));
                };
                drop(registry);
                self.close(&exited)?;
                continue;
            }
            registry.owners.insert(request.id.clone(), session.clone());
            registry.starting.insert(request.id.clone());
            return Ok(None);
        }
    }
    /// Give up the place that `reserve` held: the shell did not start, or its
    /// terminal was closed meanwhile.
    fn release(&self, registry: &mut Registry, id: &str) {
        registry.starting.remove(id);
        registry.owners.remove(id);
        self.started.notify_all();
    }
    fn handle(&self, id: &str) -> Result<Arc<owner::Handle>, ServerError> {
        self.registry.lock().unwrap().resources.get(id).map(|r|r.handle.clone()).ok_or_else(||ServerError::not_found("terminal no longer exists; the server may have restarted; no replacement was created"))
    }
    fn close(&self, id: &str) -> Result<(), ServerError> {
        if !ev_protocol::is_lower_hex(id, 32) {
            return Err(ServerError::invalid("invalid terminal id"));
        }
        self.close_owner(id, None)
    }

    fn close_owner(
        &self,
        id: &str,
        session: Option<&Arc<ev_session::Session>>,
    ) -> Result<(), ServerError> {
        let matches = |registry: &Registry| {
            session.is_none_or(|session| {
                registry
                    .owners
                    .get(id)
                    .is_some_and(|owner| Arc::ptr_eq(owner, session))
            })
        };
        let resource = {
            let mut registry = self.registry.lock().unwrap();
            if !matches(&registry) {
                return Ok(());
            }
            // close-before-create is a fence too: a pending HTTP create may not
            // have reached owner admission when the reader closes its new tab.
            if !registry.closed.contains(id)
                && !registry.owners.contains_key(id)
                && !registry.fences()
            {
                return Err(ServerError::conflict("terminal identity limit reached"));
            }
            registry.tombstone(id);
            while registry.owners.contains_key(id) && !registry.resources.contains_key(id) {
                registry = self.started.wait(registry).unwrap();
                if !matches(&registry) {
                    return Ok(());
                }
            }
            registry.resources.remove(id)
        };
        if let Some(resource) = resource {
            resource.handle.close();
            let _ = resource.task.join();
            self.registry.lock().unwrap().owners.remove(id);
            self.started.notify_all();
        }
        Ok(())
    }
    /// Called under the session owner lock. Terminal creation takes the
    /// registry first, so report uncertainty as busy instead of waiting.
    pub(crate) fn idle_for_delegated_archive(&self, session: &Arc<ev_session::Session>) -> bool {
        self.registry.try_lock().is_ok_and(|registry| {
            !registry
                .owners
                .values()
                .any(|owner| Arc::ptr_eq(owner, session))
        })
    }

    /// Closes the terminals of `session`, which was archived or deleted:
    /// its shells would run on in a directory that may be gone, and hold
    /// their places against the limit.
    pub fn close_session(&self, session: &Arc<ev_session::Session>) {
        let ids: Vec<String> = {
            let registry = self.registry.lock().unwrap();
            registry
                .owners
                .iter()
                .filter(|(_, owner)| Arc::ptr_eq(owner, session))
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in ids {
            let _ = self.close_owner(&id, Some(session));
        }
    }
    pub fn shutdown(&self) {
        let resources = {
            let mut registry = self.registry.lock().unwrap();
            registry.stopped = true;
            while registry.owners.len() != registry.resources.len() {
                registry = self.started.wait(registry).unwrap();
            }
            std::mem::take(&mut registry.resources)
        };
        for resource in resources.values() {
            resource.handle.close();
        }
        for (id, resource) in resources {
            let _ = resource.task.join();
            self.registry.lock().unwrap().owners.remove(&id);
            self.started.notify_all();
        }
    }
}
impl Drop for Manager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn info(resource: &Resource) -> wire::Info {
    let mut info = resource.info.clone();
    info.exited = resource
        .handle
        .exited
        .load(std::sync::atomic::Ordering::Acquire);
    info
}
pub(crate) fn create(call: &Call) -> Reply {
    let request: wire::Create = call.decode(&["id", "session", "size"])?;
    let session = call.app.sessions.get(&request.session)?;
    // an archived session's terminals closed with it; it takes no new one.
    if session.is_closed() {
        return Err(ev_session::SessionError::closed().into());
    }
    session.verify_workspace()?;
    let appearance = wire::Appearance::parse(call.query(wire::APPEARANCE_QUERY));
    let info = call
        .app
        .terminals
        .create(request, &session, session.cwd(), appearance)?;
    Ok(json_response(
        serde_json::to_value(info).map_err(|e| ServerError::internal(e.to_string()))?,
    ))
}
#[allow(clippy::unnecessary_wraps)] // route handlers share this signature
pub(crate) fn list(call: &Call) -> Reply {
    let registry = call.app.terminals.registry.lock().unwrap();
    let terminals: Vec<_> = registry.resources.values().map(info).collect();
    Ok(json_response(serde_json::json!({"terminals":terminals})))
}
pub(crate) fn describe(call: &Call) -> Reply {
    let registry = call.app.terminals.registry.lock().unwrap();
    let resource = registry.resources.get(call.param(0)).ok_or_else(|| {
        ServerError::not_found("terminal no longer exists; no replacement was created")
    })?;
    Ok(json_response(
        serde_json::to_value(info(resource)).map_err(|e| ServerError::internal(e.to_string()))?,
    ))
}
pub(crate) fn close(call: &Call) -> Reply {
    call.app.terminals.close(call.param(0))?;
    Ok(done())
}
pub(crate) fn attach(mut call: Call) -> Pending {
    Box::pin(async move {
        // ordinary route authentication and body admission have already completed.
        let handle = call.app.terminals.handle(call.param(0))?;
        let mut request = Request::builder()
            .method("GET")
            .uri("/")
            .body(())
            .map_err(|e| ServerError::invalid(e.to_string()))?;
        let appearance = wire::Appearance::parse(call.query(wire::APPEARANCE_QUERY));
        *request.headers_mut() = call.headers;
        let deflate = request.headers().contains_key(wire::DEFLATE_HEADER);
        let handshake = tungstenite::handshake::server::create_response(&request).map_err(|e| {
            ServerError::invalid(format!("invalid terminal WebSocket handshake: {e}"))
        })?;
        let permit = call
            .app
            .terminals
            .attachments
            .clone()
            .try_acquire_owned()
            .map_err(|_| ServerError::conflict("terminal attachment limit reached"))?;
        let upgrade = call
            .upgrade
            .take()
            .ok_or_else(|| ServerError::invalid("terminal requires an HTTP/1 upgrade"))?;
        let mut stop = call.app.shutdown.subscribe();
        call.app.terminals.tasks.spawn(async move {
            let _permit = permit;
            if *stop.borrow() {
                return;
            }
            tokio::select! {
                _ = stop.changed() => {}
                () = attached(upgrade, handle, appearance, Deflate::new(deflate)) => {}
            }
        });
        let (head, ()) = handshake.into_parts();
        let mut response = Response::new(Body::empty());
        *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
        *response.headers_mut() = head.headers;
        Ok(response)
    })
}
/// One attachment, from its upgrade to its end. Only a completed upgrade
/// takes control, so a failed one never fences a healthy controller.
async fn attached(
    upgrade: hyper::upgrade::OnUpgrade,
    handle: Arc<owner::Handle>,
    appearance: wire::Appearance,
    mut deflate: Deflate,
) {
    let limit = std::time::Duration::from_secs(5);
    let Ok(Ok(io)) = tokio::time::timeout(limit, upgrade).await else {
        return;
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(wire::MAX_INPUT + 64))
        .max_frame_size(Some(wire::MAX_INPUT + 64))
        .write_buffer_size(0)
        .max_write_buffer_size(wire::MAX_FRAME + 1024);
    let io = hyper_util::rt::TokioIo::new(io);
    let mut ws = WebSocketStream::from_raw_socket(io, Role::Server, Some(config)).await;
    match handle.attach(appearance).await {
        Ok(attachment) => connection(ws, handle, attachment, deflate).await,
        Err(error) => {
            let Ok(Ok(bytes)) = wire::Frame::Error(error)
                .encode()
                .map(|bytes| deflate.frame(bytes))
            else {
                return;
            };
            let sent = ws.send(Message::Binary(bytes.into()));
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), sent).await;
        }
    }
}
/// Tell a viewer why its input was refused, as the last frame it reads.
async fn refuse<S>(
    writer: &mut SplitSink<WebSocketStream<S>, Message>,
    reader: &mut SplitStream<WebSocketStream<S>>,
    deflate: &mut Deflate,
    reason: String,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send,
{
    let Ok(frame) = wire::Frame::Error(reason).encode() else {
        return;
    };
    let Ok(frame) = deflate.frame(frame) else {
        return;
    };
    // a final viewer-only refusal is reliable or bounded by this deadline;
    // shell lifetime is independent of attachment admission failure.
    let limit = std::time::Duration::from_secs(2);
    let sent = tokio::time::timeout(limit, writer.send(Message::Binary(frame.into()))).await;
    if !matches!(sent, Ok(Ok(()))) {
        return;
    }
    // dropping TCP with unread input can reset away the final reason.
    // drain only: no command after this refusal reaches the owner.
    let _ = tokio::time::timeout(limit, async {
        let close = tungstenite::protocol::CloseFrame {
            code: tungstenite::protocol::frame::coding::CloseCode::Policy,
            reason: "input not admitted".into(),
        };
        if writer.send(Message::Close(Some(close))).await.is_err() {
            return;
        }
        let mut bytes = 0usize;
        for _ in 0..128 {
            match reader.next().await {
                Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                Some(Ok(message)) => {
                    bytes = bytes.saturating_add(message.len());
                    if bytes >= 1 << 20 {
                        break;
                    }
                }
            }
        }
    })
    .await;
}
async fn connection<S>(
    ws: WebSocketStream<S>,
    handle: Arc<owner::Handle>,
    mut attachment: owner::Attachment,
    mut deflate: Deflate,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send,
{
    let (mut writer, mut reader) = ws.split();
    let write = async {
        while let Some(mut output) = attachment.frames.recv().await {
            let Ok(bytes) = deflate.frame(std::mem::take(&mut output.bytes)) else {
                break;
            };
            // upgraded I/O retains transport::WriteDeadline: bound stalls,
            // not the total time of a large, continuously progressing baseline.
            let sent = writer.send(Message::Binary(bytes.into())).await;
            // release byte credit after the whole WS send, then wake the owner
            // for quiet final output that was coalesced under backpressure.
            drop(output);
            handle.wake();
            if sent.is_err() {
                break;
            }
        }
    };
    let read = async {
        while let Some(Ok(message)) = reader.next().await {
            match message {
                Message::Binary(bytes) => {
                    let Ok(command) = wire::Command::decode(&bytes) else {
                        return Some("invalid terminal command; input was not admitted".to_owned());
                    };
                    if command.attachment != attachment.epoch {
                        return Some(
                            "stale terminal attachment; input was not admitted".to_owned(),
                        );
                    }
                    // a report is not input: it is neither queued nor refused.
                    if let wire::Input::Seen(revision) = command.input {
                        handle.seen(revision);
                    } else if let Err(error) = handle.input(command) {
                        return Some(error);
                    }
                }
                Message::Ping(_) | Message::Pong(_) => {}
                _ => break,
            }
        }
        None
    };
    let refusal = tokio::select! {()=write=>None,reason=read=>reason};
    if let Some(reason) = refusal {
        refuse(&mut writer, &mut reader, &mut deflate, reason).await;
    }
    // EOF only detaches. The manager and PTY owner remain alive.
}

#[cfg(test)]
mod tests;
