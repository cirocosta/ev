use crate::{App, api::ServerError};
use axum::body::{Body, Bytes};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use std::convert::Infallible;
use std::time::Duration;
use tokio_stream::wrappers::ReceiverStream;
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

#[cfg(all(test, feature = "perf"))]
pub(crate) mod perf;
#[cfg(test)]
mod tests;

pub(crate) enum Source {
    Session(ev_session::Subscription),
    Memory(ev_store::memory::Watcher),
    Notifications(ev_store::notify::Subscription),
}
impl Source {
    /// A session frame already waiting, if any.
    fn ready_line(&mut self) -> Option<Bytes> {
        match self {
            Self::Session(subscription) => subscription
                .receiver
                .try_recv()
                .ok()
                .map(|published| published.line),
            Self::Memory(_) | Self::Notifications(_) => None,
        }
    }
    async fn next_line(&mut self) -> Result<Bytes, ()> {
        match self {
            // the session encoded each frame once for all its subscribers.
            Self::Session(subscription) => subscription
                .receiver
                .recv_async()
                .await
                .map(|published| published.line)
                .map_err(|_| ()),
            Self::Memory(watcher) => {
                let event =
                    serde_json::to_value(watcher.receiver.recv_async().await.map_err(|_| ())?)
                        .map_err(|_| ())?;
                line(&event).map(Bytes::from).map_err(|_| ())
            }
            Self::Notifications(subscription) => {
                let event =
                    serde_json::to_value(subscription.receiver.recv_async().await.map_err(|_| ())?)
                        .map_err(|_| ())?;
                line(&event).map(Bytes::from).map_err(|_| ())
            }
        }
    }
}
pub(crate) async fn events(
    app: App,
    id: String,
    after: u64,
    claim: Option<String>,
) -> Result<Response, ServerError> {
    if claim.is_none() {
        let sessions = app.sessions.clone();
        let attach_id = id.clone();
        let attached = tokio::task::spawn_blocking(move || sessions.attach(&attach_id, after))
            .await
            .map_err(|error| ServerError::internal(error.to_string()))??;
        return Ok(follow(app, id, attached));
    }
    let sessions = app.sessions.clone();
    let mut subscription = tokio::task::spawn_blocking(move || {
        sessions
            .get(&id)?
            .subscribe(after, claim.as_deref().unwrap_or(""))
    })
    .await
    .map_err(|error| ServerError::internal(error.to_string()))??;
    let journaled = std::mem::take(&mut subscription.replay);
    let live = subscription.live.clone();
    Ok(values(
        app,
        journaled,
        vec![live],
        Source::Session(subscription),
        crate::frame("ping", Value::Null),
    ))
}
pub(crate) async fn memory(app: App, after: u64) -> Result<Response, ServerError> {
    let store = app.memory.clone();
    let mut watcher = tokio::task::spawn_blocking(move || store.watch(after))
        .await
        .map_err(|error| ServerError::internal(error.to_string()))??;
    let mut replay = std::mem::take(&mut watcher.replay)
        .into_iter()
        .map(|version| json!(version))
        .collect::<Vec<_>>();
    replay.push(json!({"seq":0}));
    Ok(values(
        app,
        Vec::new(),
        replay,
        Source::Memory(watcher),
        json!({"seq":0}),
    ))
}
/// Stream `journaled` NDJSON bytes as they are, then `replay`, then live
/// frames from `source`.
pub(crate) fn values(
    app: App,
    journaled: Vec<u8>,
    replay: Vec<Value>,
    mut source: Source,
    ping: Value,
) -> Response {
    let (sender, receiver) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(8);
    tokio::spawn(async move {
        let mut shutdown = app.shutdown.subscribe();
        let mut journaled = Bytes::from(journaled);
        while journaled.len() > 64 << 10 {
            let chunk = journaled.split_to(64 << 10);
            if !send_bytes(&sender, chunk).await {
                return;
            }
        }
        let mut buffer = Vec::with_capacity(64 << 10);
        buffer.extend_from_slice(&journaled);
        for event in replay {
            let Ok(bytes) = line(&event) else {
                return;
            };
            buffer.extend_from_slice(&bytes);
            if buffer.len() >= 64 << 10 && !send(&sender, std::mem::take(&mut buffer)).await {
                return;
            }
        }
        if !buffer.is_empty() && !send(&sender, buffer).await {
            return;
        }
        // an empty internal frame marks the replay boundary without retaining
        // its bytes. HTTP emits no bytes for this frame on an unencoded stream.
        if !send(&sender, Vec::new()).await {
            return;
        }
        if *shutdown.borrow() {
            return;
        }
        let mut heartbeat = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(15),
            Duration::from_secs(15),
        );
        loop {
            let bytes = tokio::select! {
                ()=sender.closed()=>return,
                _=shutdown.changed()=>return,
                _=heartbeat.tick()=>match line(&ping) {Ok(bytes)=>Bytes::from(bytes),Err(_)=>return},
                frame=source.next_line()=>match frame {Ok(bytes)=>coalesce(&mut source, bytes),Err(())=>return},
            };
            if !send_bytes(&sender, bytes).await {
                return;
            }
        }
    });
    let mut response = (
        [
            ("Content-Type", "application/x-ndjson"),
            ("Cache-Control", "no-store"),
        ],
        Body::from_stream(ReceiverStream::new(receiver)),
    )
        .into_response();
    response.extensions_mut().insert(crate::gzip::ReplayStream);
    response
}
/// Follow session `id` from `attached` without keeping it loaded: forward
/// a loaded session's frames until an unload ends its subscription, read
/// an unloaded one's records from its journal and wait for it to load,
/// and attach again from the cursor after the records sent each time.
fn follow(app: App, id: String, attached: ev_session::Attached) -> Response {
    let (sender, receiver) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(8);
    tokio::spawn(async move {
        let mut shutdown = app.shutdown.subscribe();
        let mut heartbeat = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(15),
            Duration::from_secs(15),
        );
        let ping = crate::frame("ping", Value::Null);
        let mut attached = attached;
        let mut first = true;
        loop {
            let (replay, live, next) = match &mut attached {
                ev_session::Attached::Live(subscription) => (
                    std::mem::take(&mut subscription.replay),
                    subscription.live.clone(),
                    subscription.next,
                ),
                ev_session::Attached::Dormant(dormant) => (
                    std::mem::take(&mut dormant.replay),
                    dormant.live.clone(),
                    dormant.next,
                ),
            };
            if !send_replay(&sender, replay, &live).await {
                return;
            }
            // the first replay's end flushes a compressed stream.
            if std::mem::take(&mut first) && !send(&sender, Vec::new()).await {
                return;
            }
            // a shutdown before this task subscribed changes nothing later.
            if *shutdown.borrow() {
                return;
            }
            let mut next = next;
            let started = tokio::time::Instant::now();
            match &attached {
                ev_session::Attached::Live(subscription) => loop {
                    let frame = tokio::select! {
                        ()=sender.closed()=>return,
                        _=shutdown.changed()=>return,
                        _=heartbeat.tick()=>None,
                        frame=subscription.receiver.recv_async()=>match frame {Ok(frame)=>Some(frame),Err(_)=>break},
                    };
                    let (bytes, in_order) = match frame {
                        None => match line(&ping) {
                            Ok(bytes) => (Bytes::from(bytes), true),
                            Err(_) => return,
                        },
                        Some(frame) => forward(subscription, frame, &mut next),
                    };
                    if !bytes.is_empty() && !send_bytes(&sender, bytes).await {
                        return;
                    }
                    // a record out of order: attach again from the cursor.
                    if !in_order {
                        break;
                    }
                },
                ev_session::Attached::Dormant(dormant) => loop {
                    tokio::select! {
                        ()=sender.closed()=>return,
                        _=shutdown.changed()=>return,
                        _=heartbeat.tick()=>{
                            let Ok(bytes)=line(&ping) else {return};
                            if !send(&sender,bytes).await {return;}
                        },
                        _=dormant.changed.recv_async()=>break,
                    }
                },
            }
            drop(attached);
            // a subscription that ended at once, as while the session
            // stops, waits a moment before attaching again.
            if started.elapsed() < Duration::from_secs(1) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let sessions = app.sessions.clone();
            let attach_id = id.clone();
            attached = match tokio::task::spawn_blocking(move || sessions.attach(&attach_id, next))
                .await
            {
                Ok(Ok(attached)) => attached,
                // the client attaches again and learns why.
                _ => return,
            };
        }
    });
    let mut response = (
        [
            ("Content-Type", "application/x-ndjson"),
            ("Cache-Control", "no-store"),
        ],
        Body::from_stream(ReceiverStream::new(receiver)),
    )
        .into_response();
    response.extensions_mut().insert(crate::gzip::ReplayStream);
    response
}
/// Send journaled `replay` bytes as they are, then the `live` frame.
async fn send_replay(
    sender: &tokio::sync::mpsc::Sender<Result<Bytes, Infallible>>,
    replay: Vec<u8>,
    live: &Value,
) -> bool {
    let mut replay = Bytes::from(replay);
    while replay.len() > 64 << 10 {
        if !send_bytes(sender, replay.split_to(64 << 10)).await {
            return false;
        }
    }
    let Ok(live) = line(live) else {
        return false;
    };
    let mut buffer = Vec::with_capacity(replay.len() + live.len());
    buffer.extend_from_slice(&replay);
    buffer.extend_from_slice(&live);
    send(sender, buffer).await
}
/// `first` and the frames already waiting after it, up to 64 KB, as one
/// write, moving `next` past each record; and whether every record
/// followed `next`. A record that does not is left out, and the frames
/// after it wait for the next attach, which resends from the cursor.
fn forward(
    subscription: &ev_session::Subscription,
    first: ev_session::Published,
    next: &mut u64,
) -> (Bytes, bool) {
    let mut advance = |published: &ev_session::Published| {
        let seq = published["seq"].as_u64().unwrap_or(0);
        let follows = seq == 0 || seq == *next + 1;
        if follows && seq > 0 {
            *next = seq;
        }
        follows
    };
    if !advance(&first) {
        return (Bytes::new(), false);
    }
    let Ok(second) = subscription.receiver.try_recv() else {
        return (first.line, true);
    };
    let mut buffer = Vec::with_capacity((first.line.len() + second.line.len()).max(4 << 10));
    buffer.extend_from_slice(&first.line);
    let mut waiting = Some(second);
    while let Some(published) = waiting.take() {
        if !advance(&published) {
            return (Bytes::from(buffer), false);
        }
        buffer.extend_from_slice(&published.line);
        if buffer.len() < 64 << 10 {
            waiting = subscription.receiver.try_recv().ok();
        }
    }
    (Bytes::from(buffer), true)
}
/// `first` and the frames already waiting after it, up to 64 KB, as one
/// write: a streaming turn publishes many small text deltas.
fn coalesce(source: &mut Source, first: Bytes) -> Bytes {
    let Some(next) = source.ready_line() else {
        return first;
    };
    let mut buffer = Vec::with_capacity((first.len() + next.len()).max(4 << 10));
    buffer.extend_from_slice(&first);
    buffer.extend_from_slice(&next);
    while buffer.len() < 64 << 10 {
        let Some(next) = source.ready_line() else {
            break;
        };
        buffer.extend_from_slice(&next);
    }
    Bytes::from(buffer)
}
async fn send(
    sender: &tokio::sync::mpsc::Sender<Result<Bytes, Infallible>>,
    bytes: Vec<u8>,
) -> bool {
    send_bytes(sender, Bytes::from(bytes)).await
}
async fn send_bytes(
    sender: &tokio::sync::mpsc::Sender<Result<Bytes, Infallible>>,
    bytes: Bytes,
) -> bool {
    tokio::time::timeout(WRITE_TIMEOUT, sender.send(Ok(bytes)))
        .await
        .is_ok_and(|result| result.is_ok())
}
fn line(value: &Value) -> Result<Vec<u8>, serde_json::Error> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub(crate) fn project(app: App, request: Value, environment: Vec<String>) -> Response {
    let manager = app.sessions.clone();
    prepared(
        app,
        "Preparing project workspace",
        Duration::from_mins(10),
        move |cancel, _| {
            Ok(manager
                .create_project_cancel(request, environment, cancel)?
                .info())
        },
    )
}

pub(crate) fn volumes(app: App, request: Value, environment: Vec<String>) -> Response {
    let manager = app.sessions.clone();
    // a network caller must not reach a cluster the server's owner did not
    // list for it; the session decides from the settings it places by.
    let listed_only = !app.trusted;
    prepared(
        app,
        "Pulling inputs and composing the session volume",
        // a pod's first image pull can take a while.
        Duration::from_mins(20),
        move |cancel, progress| {
            Ok(manager
                .create_volumes(request, environment, listed_only, cancel, progress)?
                .info())
        },
    )
}

/// Stream progress while slow work prepares a result, such as a session's
/// directory. A client that disconnects cancels the work; a retry with the
/// same request resumes it.
pub(crate) fn prepared(
    app: App,
    message: &'static str,
    limit: Duration,
    work: impl FnOnce(
        &tokio_util::sync::CancellationToken,
        &(dyn Fn(&str) + Sync),
    ) -> ev_session::Result<Value>
    + Send
    + 'static,
) -> Response {
    let cancel = tokio_util::sync::CancellationToken::new();
    let work_cancel = cancel.clone();
    let (steps, mut step) = tokio::sync::mpsc::unbounded_channel::<String>();
    let mut worker = tokio::task::spawn_blocking(move || {
        let progress = move |message: &str| {
            let _ = steps.send(message.to_owned());
        };
        work(&work_cancel, &progress)
    });
    let (sender, receiver) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(8);
    tokio::spawn(async move {
        let mut shutdown = app.shutdown.subscribe();
        let mut heartbeat = tokio::time::interval(Duration::from_secs(5));
        let deadline = tokio::time::sleep(limit);
        tokio::pin!(deadline);
        let initial = json!({"type":"progress","message":message});
        if sender
            .send(Ok(Bytes::from(line(&initial).unwrap_or_default())))
            .await
            .is_err()
        {
            cancel.cancel();
            let _ = (&mut worker).await;
            return;
        }
        loop {
            let next = tokio::select! {
                result=&mut worker=>{
                    let frame=match result {
                        Ok(Ok(result))=>json!({"type":"result","result":result}),
                        Ok(Err(error))=>json!({"type":"error","message":error.to_string(),"code":error.code.as_str()}),
                        Err(_)=>json!({"type":"error","message":"the worker failed","code":"unavailable"}),
                    };
                    if let Ok(bytes)=line(&frame){let _=tokio::time::timeout(WRITE_TIMEOUT,sender.send(Ok(Bytes::from(bytes)))).await;}
                    return;
                },
                ()=sender.closed()=>{cancel.cancel();let _=(&mut worker).await;return;},
                _=shutdown.changed()=>{cancel.cancel();let _=(&mut worker).await;return;},
                ()=&mut deadline=>{cancel.cancel();let _=(&mut worker).await;json!({"type":"error","message":"the work timed out; retry the same request","code":"unavailable"})},
                Some(message)=step.recv()=>json!({"type":"progress","message":message}),
                _=heartbeat.tick()=>json!({"type":"heartbeat"}),
            };
            let terminal = next["type"] == "error";
            let Ok(bytes) = line(&next) else {
                cancel.cancel();
                let _ = (&mut worker).await;
                return;
            };
            if !tokio::time::timeout(WRITE_TIMEOUT, sender.send(Ok(Bytes::from(bytes))))
                .await
                .is_ok_and(|r| r.is_ok())
            {
                cancel.cancel();
                let _ = (&mut worker).await;
                return;
            }
            if terminal {
                return;
            }
        }
    });
    (
        [
            ("Content-Type", "application/x-ndjson"),
            ("Cache-Control", "no-store"),
        ],
        Body::from_stream(ReceiverStream::new(receiver)),
    )
        .into_response()
}
