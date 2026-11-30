use crate::{App, error::ServerError};
use axum::body::{Body, Bytes};
use axum::http::HeaderValue;
use axum::response::{IntoResponse, Response};
use ev_protocol::Jitter;
use serde_json::{Value, json};
use std::convert::Infallible;
use std::time::Duration;
use tokio_stream::wrappers::ReceiverStream;
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// How often a stream sends a `ping`. The clients give up on a stream
/// that is silent for 45 seconds.
const PING_EVERY: Duration = Duration::from_secs(15);

/// The heartbeat of one stream: a tick every [`PING_EVERY`], the first
/// after a wait drawn from the second half of it. Streams that attach in
/// the same instant, as when their server restarts, would otherwise ping
/// together for as long as they live. Only the phase is drawn: the
/// period stays, so no gap between pings is longer than it.
pub(crate) fn heartbeat(jitter: &mut Jitter) -> tokio::time::Interval {
    tokio::time::interval_at(
        tokio::time::Instant::now() + jitter.at_most(PING_EVERY),
        PING_EVERY,
    )
}

#[cfg(all(test, feature = "perf"))]
pub(crate) mod perf;
mod raw;
#[cfg(test)]
pub(crate) mod tests;

pub(crate) enum Source {
    Memory(ev_store::memory::Watcher),
    Notifications(ev_store::notify::Subscription),
}
impl Source {
    async fn next_line(&mut self) -> Result<Bytes, ()> {
        match self {
            Self::Memory(watcher) => {
                let event = watcher.receiver.recv_async().await.map_err(|_| ())?;
                line(event.as_ref()).map(Bytes::from).map_err(|_| ())
            }
            Self::Notifications(subscription) => {
                let event = subscription.receiver.recv_async().await.map_err(|_| ())?;
                line(&event).map(Bytes::from).map_err(|_| ())
            }
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub(crate) enum EventView {
    Full,
    Compact,
}

pub(crate) async fn events(
    app: App,
    id: String,
    after: u64,
    view: EventView,
) -> Result<Response, ServerError> {
    let attached = attach(&app, &id, after, view).await?;
    Ok(follow(app, id, attached, view))
}

async fn attach(
    app: &App,
    id: &str,
    after: u64,
    view: EventView,
) -> Result<ev_session::Attached, ServerError> {
    let sessions = app.sessions.clone();
    let id = id.to_owned();
    tokio::task::spawn_blocking(move || {
        let mut attached = sessions.attach(&id, after)?;
        project_replay(&mut attached, view).map_err(|error| {
            ServerError::internal(format!("cannot project session replay: {error}"))
        })?;
        Ok(attached)
    })
    .await?
}

fn project_replay(
    attached: &mut ev_session::Attached,
    view: EventView,
) -> Result<(), serde_json::Error> {
    let matchers = Matchers::new();
    match attached {
        ev_session::Attached::Live(subscription) => {
            for piece in &mut subscription.replay {
                if let Some(bytes) = project_lines(piece, view, &matchers)? {
                    *piece = Bytes::from(bytes);
                }
            }
        }
        ev_session::Attached::Dormant(dormant) => {
            if let Some(bytes) = project_lines(&dormant.replay, view, &matchers)? {
                dormant.replay = bytes;
            }
        }
    }
    Ok(())
}

/// The substrings that say a logged record may need projecting, built
/// once per stream rather than once per replayed record. Escaped keys are
/// recognized too, including in journals written by older versions.
struct Matchers {
    replay: memchr::memmem::Finder<'static>,
    escaped: memchr::memmem::Finder<'static>,
    reasoning: memchr::memmem::Finder<'static>,
    encrypted: memchr::memmem::Finder<'static>,
    checkpoint: memchr::memmem::Finder<'static>,
    edit: memchr::memmem::Finder<'static>,
}

impl Matchers {
    fn new() -> Self {
        let find = |needle: &'static [u8]| memchr::memmem::Finder::new(needle);
        Self {
            replay: find(b"\"replay\""),
            escaped: find(br"\u00"),
            reasoning: find(b"\"reasoning\""),
            encrypted: find(b"\"encrypted_content\""),
            checkpoint: find(b"\"compaction"),
            edit: find(b"\"edit\""),
        }
    }

    /// Whether `bytes` may hold a record `view` changes. Most full replay
    /// pieces cannot contain a private field; the compact view changes
    /// only a record with a replay or an edit (see `needs_projection`).
    fn may_project(&self, bytes: &[u8], view: EventView) -> bool {
        let has = |finder: &memchr::memmem::Finder<'_>| finder.find(bytes).is_some();
        if has(&self.escaped) {
            return true;
        }
        match view {
            EventView::Compact => has(&self.replay) || has(&self.edit),
            EventView::Full => {
                has(&self.replay)
                    && (has(&self.reasoning) || has(&self.encrypted) || has(&self.checkpoint))
            }
        }
    }
}

/// Build a new piece only when a record changes. The logged bytes of
/// unaffected records, including their field order and escaping, pass through.
fn project_lines(
    piece: &[u8],
    view: EventView,
    matchers: &Matchers,
) -> Result<Option<Vec<u8>>, serde_json::Error> {
    let may_project = |bytes: &[u8]| matchers.may_project(bytes, view);
    if !may_project(piece) {
        return Ok(None);
    }
    let mut output = None;
    let mut offset = 0;
    for bytes in piece.split_inclusive(|&b| b == b'\n') {
        let start = offset;
        offset += bytes.len();
        if may_project(bytes) {
            match raw::plan(bytes, view) {
                Ok(Some(plan)) => {
                    let out = output.get_or_insert_with(|| piece[..start].to_vec());
                    plan.write(out)?;
                    out.push(b'\n');
                    continue;
                }
                Ok(None) => {}
                Err(raw::Fallback) => {
                    let mut event = serde_json::from_slice(bytes)?;
                    if needs_projection(&event, view) {
                        project_event(&mut event, view);
                        let out = output.get_or_insert_with(|| piece[..start].to_vec());
                        serde_json::to_writer(&mut *out, &event)?;
                        out.push(b'\n');
                        continue;
                    }
                }
            }
        }
        if let Some(out) = &mut output {
            out.extend_from_slice(bytes);
        }
    }
    Ok(output)
}

fn needs_projection(event: &Value, view: EventView) -> bool {
    match event["type"].as_str() {
        Some("compact") => event["compact"]["replay"]["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(private_item)),
        Some("message") if matches!(view, EventView::Compact) => {
            event["message"].get("replay").is_some()
                || event["message"]["facts"]["edit"]
                    .as_object()
                    .is_some_and(|edit| edit.keys().any(|key| key != "path"))
        }
        Some("message") => event["message"]["replay"]["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(private_item)),
        _ => false,
    }
}

fn private_item(item: &Value) -> bool {
    matches!(
        item["type"].as_str(),
        Some("reasoning" | "compaction" | "compaction_summary")
    ) || item.get("encrypted_content").is_some()
}

fn project_event(event: &mut Value, view: EventView) {
    if event["type"] == "compact" {
        // a native checkpoint without its ciphertext is not valid replay.
        if let Some(compact) = event["compact"].as_object_mut() {
            compact.remove("replay");
        }
        return;
    }
    if matches!(view, EventView::Full) {
        if let Some(message) = event["message"].as_object_mut() {
            // a partial native replay is not a faithful provider transcript.
            message.remove("replay");
        }
        return;
    }
    if let Some(message) = event["message"].as_object_mut() {
        message.remove("replay");
    }
    if let Some(edit) = event
        .pointer_mut("/message/facts/edit")
        .and_then(Value::as_object_mut)
    {
        edit.retain(|key, _| key == "path");
    }
}
pub(crate) async fn memory(app: App, after: u64) -> Result<Response, ServerError> {
    let store = app.memory.clone();
    let watcher = tokio::task::spawn_blocking(move || store.watch(after)).await??;
    Ok(values(&app, Source::Memory(watcher)))
}

/// Stream the initial replay or snapshot, then live frames and heartbeats.
pub(crate) fn values(app: &App, source: Source) -> Response {
    let (sender, receiver) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(8);
    let mut shutdown = app.shutdown.subscribe();
    tokio::spawn(async move {
        let mut buffer = Vec::with_capacity(64 << 10);
        let mut source = match source {
            Source::Memory(mut watcher) => {
                if let Some(mut replay) = watcher.take_replay() {
                    while replay.has_more() {
                        if sender.is_closed() {
                            return;
                        }
                        // only the disk cursor belongs to the blocking job.
                        let seq = replay.next_seq();
                        let mut job = tokio::task::spawn_blocking(move || {
                            let page = replay.next_page();
                            (replay, page)
                        });
                        let result = tokio::select! {
                            biased;
                            () = sender.closed() => {
                                job.abort();
                                return;
                            }
                            result = &mut job => result,
                        };
                        let page = result
                            .map_err(|error| format!("worker at sequence {seq}: {error}"))
                            .and_then(|(next, page)| {
                                page.map(|page| (next, page))
                                    .map_err(|error| format!("page from sequence {seq}: {error}"))
                            });
                        let (next, page) = match page {
                            Ok(page) => page,
                            Err(error) => {
                                eprintln!("ev: memory replay {error}");
                                // keep complete records buffered from earlier pages. a
                                // JSON string cannot look like ready to older clients.
                                buffer.extend_from_slice(b"\"memory_replay_failed\"\n");
                                let _ = send(&sender, buffer).await;
                                return;
                            }
                        };
                        replay = next;
                        for event in page {
                            if serde_json::to_writer(&mut buffer, &event).is_err() {
                                return;
                            }
                            buffer.push(b'\n');
                            if buffer.len() >= 64 << 10
                                && !send(&sender, std::mem::take(&mut buffer)).await
                            {
                                return;
                            }
                        }
                    }
                }
                // page boundaries stay off the wire. gzip picks the stream
                // encoding from the first frame, which can include ready.
                buffer.extend_from_slice(b"{\"type\":\"ready\"}\n");
                Source::Memory(watcher)
            }
            Source::Notifications(mut subscription) => {
                let initial = std::mem::take(&mut subscription.snapshot);
                let snapshot = json!({"type":"snapshot","version":initial.version,"notifications":initial.notifications});
                if serde_json::to_writer(&mut buffer, &snapshot).is_err() {
                    return;
                }
                buffer.push(b'\n');
                Source::Notifications(subscription)
            }
        };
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
        let mut heartbeat = heartbeat(&mut Jitter::new());
        loop {
            let bytes = tokio::select! {
                ()=sender.closed()=>return,
                _=shutdown.changed()=>return,
                _=heartbeat.tick()=>match line(&json!({"type":"ping"})) {Ok(bytes)=>Bytes::from(bytes),Err(_)=>return},
                frame=source.next_line()=>match frame {Ok(bytes)=>bytes,Err(())=>return},
            };
            if !send_bytes(&sender, bytes).await {
                return;
            }
        }
    });
    let mut response = ndjson(receiver);
    response.extensions_mut().insert(crate::gzip::ReplayStream);
    response
}
/// Follow session `id` from `attached` without keeping it loaded: forward
/// a loaded session's frames until an unload ends its subscription, read
/// an unloaded one's records from its journal and wait for it to load,
/// and attach again from the cursor after the records sent each time.
fn follow(app: App, id: String, attached: ev_session::Attached, view: EventView) -> Response {
    let (sender, receiver) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(8);
    // the first attachment's lineage, sent as a header before any replay so
    // a client can tell before it reads a record whether they continue the
    // history it holds. later attachments must keep it, as below.
    let header = lineage_of(&attached);
    tokio::spawn(async move {
        let mut shutdown = app.shutdown.subscribe();
        let mut heartbeat = heartbeat(&mut Jitter::new());
        let mut attached = attached;
        let mut lineage = lineage_of(&attached);
        let mut first = true;
        let mut reattaches = 0;
        loop {
            let (replay, live, next) = match &mut attached {
                ev_session::Attached::Live(subscription) => (
                    std::mem::take(&mut subscription.replay),
                    &subscription.live,
                    subscription.next,
                ),
                ev_session::Attached::Dormant(dormant) => (
                    vec![Bytes::from(std::mem::take(&mut dormant.replay))],
                    &dormant.live,
                    dormant.next,
                ),
            };
            let Some(current) = live["live"]["lineage"].as_str() else {
                return;
            };
            if lineage.get_or_insert_with(|| current.to_owned()) != current {
                // the cursor belongs to another history. Let the client reconnect.
                return;
            }
            if !send_replay(&sender, replay, live).await {
                return;
            }
            // the first replay's end flushes a compressed stream.
            if std::mem::replace(&mut first, false) && !send(&sender, Vec::new()).await {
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
                        None => match line(&crate::ping()) {
                            Ok(bytes) => (Bytes::from(bytes), true),
                            Err(_) => return,
                        },
                        Some(frame) => forward(subscription, frame, &mut next, view),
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
                            let Ok(bytes)=line(&crate::ping()) else {return};
                            if !send(&sender,bytes).await {return;}
                        },
                        _=dormant.changed.recv_async()=>break,
                    }
                },
            }
            // a subscriber removed for a full queue has forwarded what the
            // queue held; it learns why before the next attach's replay.
            if let ev_session::Attached::Live(subscription) = &attached
                && let Some(missed) = subscription.behind()
            {
                let Ok(bytes) = slow(missed).and_then(|ping| line(&ping)) else {
                    return;
                };
                if !send(&sender, bytes).await {
                    return;
                }
            }
            drop(attached);
            // a subscription that ended at once, as while the session
            // stops, waits a moment before attaching again.
            if started.elapsed() < Duration::from_secs(1) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            attached = match attach(&app, &id, next, view).await {
                Ok(attached) => attached,
                // the client attaches again and learns why.
                _ => return,
            };
            if let ev_session::Attached::Live(subscription) = &attached {
                reattaches += 1;
                subscription.note_reattach(reattaches);
            }
        }
    });
    let mut response = ndjson(receiver);
    response.extensions_mut().insert(crate::gzip::ReplayStream);
    named(response, header)
}
/// `response` with `lineage` in its header, when there is one.
fn named(mut response: Response, lineage: Option<String>) -> Response {
    if let Some(value) = lineage.and_then(|lineage| HeaderValue::from_str(&lineage).ok()) {
        response.headers_mut().insert(LINEAGE_HEADER, value);
    }
    response
}
/// The lineage `attached`'s `live` frame names.
fn lineage_of(attached: &ev_session::Attached) -> Option<String> {
    let live = match attached {
        ev_session::Attached::Live(subscription) => &subscription.live,
        ev_session::Attached::Dormant(dormant) => &dormant.live,
    };
    live["live"]["lineage"].as_str().map(str::to_owned)
}
/// The journal lineage of an events response's first replay (#1562).
pub(crate) const LINEAGE_HEADER: &str = "x-ev-lineage";
/// The `ping` that tells a stream's client the session removed its
/// subscriber for a full queue, after `missed` transient frames. Clients
/// that know no reason in a ping take it as a keep-alive.
fn slow(missed: u64) -> Result<Value, serde_json::Error> {
    let mut ping = crate::ping();
    ping["ping"] = serde_json::to_value(ev_protocol::Ping {
        reason: ev_protocol::AttachReason::Slow,
        missed,
    })?;
    Ok(ping)
}
/// Send journaled `replay` pieces as they are, then the `live` frame.
async fn send_replay(
    sender: &tokio::sync::mpsc::Sender<Result<Bytes, Infallible>>,
    replay: Vec<Bytes>,
    live: &Value,
) -> bool {
    let Ok(live) = line(live) else {
        return false;
    };
    for chunk in ReplayChunks::new(replay, live) {
        if !send_bytes(sender, chunk).await {
            return false;
        }
    }
    true
}
/// The HTTP chunks of the joined replay pieces: 64 KiB while more than that
/// remains, then the rest with the live line. Pieces are copied only into
/// the one chunk being filled, and a whole 64 KiB of a piece is not copied.
struct ReplayChunks {
    pieces: std::vec::IntoIter<Bytes>,
    piece: Bytes,
    /// the bytes of `piece` already taken; copying from the slice keeps the
    /// reference count out of the per-line cost.
    at: usize,
    /// replay bytes not yet sent, including those in `buffer`.
    left: usize,
    buffer: Vec<u8>,
    live: Option<Vec<u8>>,
}
impl ReplayChunks {
    const CHUNK: usize = 64 << 10;

    fn new(pieces: Vec<Bytes>, live: Vec<u8>) -> Self {
        Self {
            left: pieces.iter().map(Bytes::len).sum(),
            pieces: pieces.into_iter(),
            piece: Bytes::new(),
            at: 0,
            buffer: Vec::new(),
            live: Some(live),
        }
    }
}
impl Iterator for ReplayChunks {
    type Item = Bytes;

    fn next(&mut self) -> Option<Bytes> {
        let live = self.live.as_ref()?;
        loop {
            if self.at == self.piece.len() {
                let Some(piece) = self.pieces.next() else {
                    break;
                };
                self.piece = piece;
                self.at = 0;
                continue;
            }
            // the buffer is empty whenever a chunk is due, so at the tail it
            // holds only tail bytes.
            let due = self.left > Self::CHUNK;
            let have = self.piece.len() - self.at;
            if due && self.buffer.is_empty() && have >= Self::CHUNK {
                self.left -= Self::CHUNK;
                self.at += Self::CHUNK;
                return Some(self.piece.slice(self.at - Self::CHUNK..self.at));
            }
            let take = if due {
                (Self::CHUNK - self.buffer.len()).min(have)
            } else {
                have
            };
            if self.buffer.is_empty() {
                self.buffer.reserve_exact(if due {
                    Self::CHUNK
                } else {
                    self.left + live.len()
                });
            }
            self.buffer
                .extend_from_slice(&self.piece[self.at..self.at + take]);
            self.at += take;
            if due && self.buffer.len() == Self::CHUNK {
                self.left -= Self::CHUNK;
                return Some(Bytes::from(std::mem::take(&mut self.buffer)));
            }
        }
        let live = self.live.take()?;
        self.buffer.extend_from_slice(&live);
        Some(Bytes::from(std::mem::take(&mut self.buffer)))
    }
}
/// `first` and the frames already waiting after it, as `coalesce` joins
/// them, moving `next` past each record; and whether every record followed
/// `next`. A record that does not is left out, and the frames after it wait
/// for the next attach, which resends from the cursor.
fn forward(
    subscription: &ev_session::Subscription,
    first: ev_session::Published,
    next: &mut u64,
    view: EventView,
) -> (Bytes, bool) {
    let mut in_order = true;
    let mut advance = |published: ev_session::Published| {
        let seq = published["seq"].as_u64().unwrap_or(0);
        in_order = seq == 0 || seq == *next + 1;
        if in_order && seq > 0 {
            *next = seq;
        }
        in_order.then(|| {
            if needs_projection(&published.event, view) {
                let mut event = std::sync::Arc::unwrap_or_clone(published.event);
                project_event(&mut event, view);
                Bytes::from(line(&event).expect("a JSON value serializes to a vector"))
            } else {
                published.line
            }
        })
    };
    let Some(first) = advance(first) else {
        return (Bytes::new(), false);
    };
    let bytes = coalesce(first, || {
        subscription.receiver.try_recv().ok().and_then(&mut advance)
    });
    (bytes, in_order)
}
/// `first` and what `ready` yields after it, up to 64 KB, as one write: a
/// streaming turn publishes many small text deltas. A lone frame is not copied.
fn coalesce(first: Bytes, mut ready: impl FnMut() -> Option<Bytes>) -> Bytes {
    let Some(second) = ready() else {
        return first;
    };
    let mut buffer = Vec::with_capacity((first.len() + second.len()).max(4 << 10));
    buffer.extend_from_slice(&first);
    buffer.extend_from_slice(&second);
    while buffer.len() < 64 << 10 {
        let Some(next) = ready() else {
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
fn line(value: &impl serde::Serialize) -> Result<Vec<u8>, serde_json::Error> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    Ok(bytes)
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
            let permissions = request["settings"]["permissions"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            manager
                .create_volumes(request, environment, listed_only, cancel, progress)?
                .created(&permissions)
        },
    )
}

/// Stream progress while slow work prepares a result, such as a session's
/// directory. A client that disconnects cancels the work; a retry with the
/// same request resumes it.
pub(crate) fn prepared<E: Into<ServerError> + Send + 'static>(
    app: App,
    message: &'static str,
    limit: Duration,
    work: impl FnOnce(&tokio_util::sync::CancellationToken, &(dyn Fn(&str) + Sync)) -> Result<Value, E>
    + Send
    + 'static,
) -> Response {
    let cancel = tokio_util::sync::CancellationToken::new();
    let work_cancel = cancel.clone();
    // tests can observe cancellation before releasing blocked work.
    #[cfg(test)]
    let observed_cancel = cancel.clone();
    let (steps, mut step) = tokio::sync::mpsc::unbounded_channel::<String>();
    let (sender, receiver) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(8);
    tokio::spawn(async move {
        let mut shutdown = app.shutdown.subscribe();
        let mut heartbeat = tokio::time::interval(Duration::from_secs(5));
        // the work holds a blocking thread for minutes: it waits for one
        // of the few places such work has, pinging so the caller stays.
        let admission = app.transfers.clone().acquire_owned();
        tokio::pin!(admission);
        let permit = loop {
            tokio::select! {
                // a free place is taken at once, before any ping.
                biased;
                permit=&mut admission=>break permit,
                ()=sender.closed()=>return,
                _=shutdown.changed()=>return,
                _=heartbeat.tick()=>{
                    let Ok(ping)=line(&json!({"type":"ping"})) else {return};
                    if !send(&sender,ping).await {return;}
                },
            }
        };
        let mut worker = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let progress = move |message: &str| {
                let _ = steps.send(message.to_owned());
            };
            work(&work_cancel, &progress)
        });
        // the limit runs from when the work began, not while it waited.
        let deadline = tokio::time::sleep(limit);
        tokio::pin!(deadline);
        // whether the worker still runs when the stream ends.
        let running = async {
            let initial = json!({"type":"progress","message":message});
            if !send(&sender, line(&initial).unwrap_or_default()).await {
                return true;
            }
            loop {
                let next = tokio::select! {
                    result=&mut worker=>{
                        let frame=match result {
                            Ok(Ok(result))=>json!({"type":"result","result":result}),
                            Ok(Err(error))=>failed(error),
                            Err(error)=>failed(error),
                        };
                        if let Ok(bytes)=line(&frame){let _=send(&sender,bytes).await;}
                        return false;
                    },
                    ()=sender.closed()=>return true,
                    _=shutdown.changed()=>return true,
                    ()=&mut deadline=>{
                        cancel.cancel();
                        let frame=match (&mut worker).await {
                            Ok(Ok(result))=>json!({"type":"result","result":result}),
                            _=>failed(ev_session::SessionError::unavailable("the work timed out; retry the same request")),
                        };
                        if let Ok(bytes)=line(&frame){let _=send(&sender,bytes).await;}
                        return false;
                    },
                    Some(message)=step.recv()=>json!({"type":"progress","message":message}),
                    _=heartbeat.tick()=>json!({"type":"ping"}),
                };
                let sent = match line(&next) {
                    Ok(bytes) => send(&sender, bytes).await,
                    Err(_) => false,
                };
                if !sent {
                    return true;
                }
            }
        }
        .await;
        if running {
            cancel.cancel();
            let _ = worker.await;
        }
    });
    let response = ndjson(receiver);
    #[cfg(test)]
    let response = {
        let mut response = response;
        response.extensions_mut().insert(observed_cancel);
        response
    };
    response
}
/// The frame that ends a preparation stream in failure: the error an HTTP
/// response would have carried, with its status, since the stream's own
/// status was sent before the work began.
fn failed(error: impl Into<ServerError>) -> Value {
    let error = error.into();
    json!({"type":"error","message":error.message,"code":error.code,"status":error.status.as_u16()})
}
/// An uncached NDJSON response carrying `receiver`'s frames.
fn ndjson(receiver: tokio::sync::mpsc::Receiver<Result<Bytes, Infallible>>) -> Response {
    (
        [
            ("Content-Type", "application/x-ndjson"),
            ("Cache-Control", "no-store"),
        ],
        Body::from_stream(ReceiverStream::new(receiver)),
    )
        .into_response()
}
