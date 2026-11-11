//! A rendezvous relay: a server and a client that cannot reach each other
//! both dial out, and the relay forwards binary WebSocket messages between
//! them. It holds no ev state; what it forwards is opaque.
pub mod dial;
mod forward;
mod link;
mod peer;
mod stream;
mod tls;

pub use forward::forward;
pub use link::Link;
pub use peer::{Peer, PeerConnection, PeerStream, RelayHandle, serve_relay};
pub use stream::Stream;
pub use tls::{Identity, TlsStream, tls_connect};

use std::{
    collections::HashMap,
    future::Future,
    io,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    extract::{
        Path, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
    serve::ListenerExt,
};
use futures_util::{SinkExt, StreamExt};
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot},
    time::{interval_at, timeout},
};

pub const DEFAULT_LISTEN: &str = "0.0.0.0:7460";
/// The largest message a side may send: 64 KiB of payload and some framing.
pub const MAX_MESSAGE: usize = 65 * 1024;
pub const PING_EVERY: Duration = Duration::from_secs(25);
/// A socket that stays silent this long, pongs included, is dropped.
pub const IDLE: Duration = Duration::from_secs(75);
pub const CONNECT_WAIT: Duration = Duration::from_secs(10);
pub const MAX_PENDING_PER_KEY: usize = 64;
/// Pending connects and spliced pairs together.
pub const MAX_PAIRS_PER_KEY: usize = 256;

/// Whether `key` is a rendezvous name: 32 to 64 characters of `[a-z0-9]`.
#[must_use]
pub fn valid_key(key: &str) -> bool {
    (32..=64).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Serves until `shutdown` completes.
pub async fn serve(
    listener: TcpListener,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    run(listener, shutdown, CONNECT_WAIT).await
}

async fn run(
    listener: TcpListener,
    shutdown: impl Future<Output = ()> + Send + 'static,
    wait: Duration,
) -> io::Result<()> {
    let relay = Arc::new(Relay {
        state: Mutex::default(),
        wait,
    });
    let app = Router::new()
        .route("/v1/serve/{key}", get(register))
        .route("/v1/connect/{key}", get(connect))
        .route("/v1/accept/{id}", get(accept))
        .with_state(relay);
    // small frames held back by Nagle's algorithm would each wait for the
    // peer's delayed acknowledgement of the one before.
    let listener = listener.tap_io(|stream| {
        let _ = stream.set_nodelay(true);
    });
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
}

struct Relay {
    state: Mutex<Tables>,
    wait: Duration,
}

#[derive(Default)]
struct Tables {
    servers: HashMap<String, Server>,
    pending: HashMap<String, Pending>,
    /// Pending connects and spliced pairs, by key.
    pairs: HashMap<String, usize>,
    generation: u64,
}

struct Server {
    generation: u64,
    /// Dropping it closes the control socket.
    notify: mpsc::Sender<Message>,
}

struct Pending {
    key: String,
    accept: oneshot::Sender<WebSocket>,
}

/// A client's place under its key, from the connect until the pair ends.
struct Lease {
    relay: Arc<Relay>,
    key: String,
    id: String,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = self.relay.state.lock().unwrap();
        state.pending.remove(&self.id);
        if let Some(count) = state.pairs.get_mut(&self.key) {
            *count -= 1;
            if *count == 0 {
                state.pairs.remove(&self.key);
            }
        }
    }
}

impl Relay {
    fn register(&self, key: &str, notify: mpsc::Sender<Message>) -> u64 {
        let mut state = self.state.lock().unwrap();
        state.generation += 1;
        let generation = state.generation;
        // the replaced server's sender drops here, which closes its socket.
        state
            .servers
            .insert(key.to_owned(), Server { generation, notify });
        generation
    }

    fn unregister(&self, key: &str, generation: u64) {
        let mut state = self.state.lock().unwrap();
        if state
            .servers
            .get(key)
            .is_some_and(|s| s.generation == generation)
        {
            state.servers.remove(key);
        }
    }

    fn reserve(
        self: &Arc<Self>,
        key: &str,
        accept: oneshot::Sender<WebSocket>,
    ) -> Result<Lease, StatusCode> {
        let mut state = self.state.lock().unwrap();
        let server = state.servers.get(key).ok_or(StatusCode::NOT_FOUND)?;
        let pending = state.pending.values().filter(|p| p.key == key).count();
        let pairs = state.pairs.get(key).copied().unwrap_or(0);
        if pending >= MAX_PENDING_PER_KEY || pairs >= MAX_PAIRS_PER_KEY {
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        let mut raw = [0; 16];
        getrandom::fill(&mut raw).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let id = format!("{:032x}", u128::from_be_bytes(raw));
        let notice = format!(r#"{{"incoming":"{id}"}}"#);
        // a closed or full control channel is a server that is not listening.
        server
            .notify
            .try_send(Message::Binary(notice.into_bytes().into()))
            .map_err(|_| StatusCode::NOT_FOUND)?;
        let key = key.to_owned();
        state.pending.insert(
            id.clone(),
            Pending {
                key: key.clone(),
                accept,
            },
        );
        *state.pairs.entry(key.clone()).or_default() += 1;
        Ok(Lease {
            relay: self.clone(),
            key,
            id,
        })
    }
}

fn limits(ws: WebSocketUpgrade) -> WebSocketUpgrade {
    // each send flushes, so the socket's own buffer never holds more than
    // one message; the cap makes that bound explicit.
    ws.max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE)
        .write_buffer_size(0)
        .max_write_buffer_size(2 * MAX_MESSAGE)
}

async fn register(
    State(relay): State<Arc<Relay>>,
    Path(key): Path<String>,
    ws: WebSocketUpgrade,
) -> Response {
    if !valid_key(&key) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (notify, outbox) = mpsc::channel(MAX_PENDING_PER_KEY);
    let generation = relay.register(&key, notify);
    limits(ws).on_upgrade(move |socket| async move {
        pump(socket, outbox, None).await;
        relay.unregister(&key, generation);
    })
}

async fn connect(
    State(relay): State<Arc<Relay>>,
    Path(key): Path<String>,
    ws: WebSocketUpgrade,
) -> Response {
    if !valid_key(&key) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (accept, accepted) = oneshot::channel();
    let lease = match relay.reserve(&key, accept) {
        Ok(lease) => lease,
        Err(status) => return status.into_response(),
    };
    limits(ws).on_upgrade(move |mut client| async move {
        let wait = lease.relay.wait;
        if let Ok(Ok(server)) = timeout(wait, accepted).await {
            splice(client, server).await;
        } else {
            let _ = timeout(IDLE, client.close()).await;
        }
        drop(lease);
    })
}

async fn accept(
    State(relay): State<Arc<Relay>>,
    Path(id): Path<String>,
    ws: WebSocketUpgrade,
) -> Response {
    let Some(pending) = relay.state.lock().unwrap().pending.remove(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    limits(ws).on_upgrade(move |server| async move {
        // a client that gave up leaves the socket to close on drop.
        let _ = pending.accept.send(server);
    })
}

/// Each side's reader feeds the other side's writer through a one-message
/// queue, so a side is read only as fast as the other accepts writes.
async fn splice(a: WebSocket, b: WebSocket) {
    let (to_b, from_a) = mpsc::channel(1);
    let (to_a, from_b) = mpsc::channel(1);
    tokio::join!(pump(a, from_b, Some(to_b)), pump(b, from_a, Some(to_a)));
}

/// Runs one socket until it ends: `outbox` is written to it, with a ping
/// each `PING_EVERY`; its binary messages go to `inbox`, or are ignored. A
/// text message, a limit breach, silence or an error ends it, which drops
/// both queue ends and so ends the other side too.
async fn pump(
    ws: WebSocket,
    mut outbox: mpsc::Receiver<Message>,
    inbox: Option<mpsc::Sender<Message>>,
) {
    let (mut sink, mut stream) = ws.split();
    let write = async {
        let mut ping = interval_at(tokio::time::Instant::now() + PING_EVERY, PING_EVERY);
        loop {
            let message = tokio::select! {
                message = outbox.recv() => match message {
                    Some(message) => message,
                    None => break,
                },
                _ = ping.tick() => Message::Ping(axum::body::Bytes::new()),
            };
            if !matches!(timeout(IDLE, sink.send(message)).await, Ok(Ok(()))) {
                return;
            }
        }
        let _ = timeout(IDLE, sink.close()).await;
    };
    let read = async {
        while let Ok(Some(Ok(message))) = timeout(IDLE, stream.next()).await {
            match (message, &inbox) {
                (Message::Ping(_) | Message::Pong(_), _) | (Message::Binary(_), None) => {}
                (message @ Message::Binary(_), Some(inbox)) => {
                    if inbox.send(message).await.is_err() {
                        break;
                    }
                }
                _ => break,
            }
        }
    };
    tokio::select! {
        () = write => {}
        () = read => {}
    }
}

#[cfg(test)]
mod e2e;
#[cfg(test)]
mod forward_tests;
#[cfg(test)]
mod peer_tests;
#[cfg(test)]
mod tests;
