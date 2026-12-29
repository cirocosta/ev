//! One local, ephemeral dictation. Nothing here targets a chat session.
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use ev_provider::dictation::{Policy, Subscription};
use ev_voice::transcription::{Audio, Client, Credentials, MAX_RECORDING_DURATION};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::{
    sync::{Mutex, mpsc, watch},
    time::{Instant, sleep_until, timeout},
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::server::create_response,
        protocol::{Role, WebSocketConfig},
    },
};
use tokio_util::sync::CancellationToken;

use super::Service;
use crate::{
    error::ServerError,
    routes::{Call, Pending},
};

const RATE: u32 = 24_000;
const BYTES_PER_SECOND: usize = RATE as usize * 2;
const FRAME: usize = BYTES_PER_SECOND / 10;
const IDLE: Duration = Duration::from_secs(10);
const FINISH: Duration = Duration::from_secs(50);
type Socket = WebSocketStream<hyper_util::rt::TokioIo<hyper::upgrade::Upgraded>>;
type Failure = &'static str;

#[derive(Default)]
pub(super) struct Slot {
    owner: Arc<Mutex<()>>,
    stop: CancellationToken,
    #[cfg(test)]
    endpoint: std::sync::OnceLock<std::net::SocketAddr>,
}

impl Slot {
    pub(super) async fn close(&self) {
        self.stop.cancel();
        // wait for both the stream and any outstanding login read.
        let _closed = self.owner.lock().await;
    }
}

pub(crate) fn open(mut call: Call) -> Pending {
    Box::pin(async move {
        let mut request = Request::new(());
        *request.headers_mut() = call.headers;
        let response = create_response(&request)
            .map_err(|_| ServerError::invalid("invalid dictation WebSocket handshake"))?;
        let upgrade = call
            .upgrade
            .take()
            .ok_or_else(|| ServerError::invalid("dictation requires an HTTP/1 upgrade"))?;
        let service = super::service(&call.app).clone();
        let slot = &service.dictation;
        let owner = slot.owner.clone().try_lock_owned();
        if slot.stop.is_cancelled() || *call.app.shutdown.borrow() {
            return Err(ServerError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                "server is stopping",
            ));
        }
        let owner = owner.map_err(|_| ServerError::conflict("dictation already in use"))?;
        let shutdown = call.app.shutdown.subscribe();
        tokio::spawn(async move {
            let cancelled = Arc::new(AtomicBool::new(false));
            let owner = Arc::new(owner);
            tokio::select! {
                biased;
                () = service.dictation.stop.cancelled() => {}
                () = crate::wait_shutdown(shutdown) => {}
                () = exchange(upgrade, &service, &owner, &cancelled) => {}
            }
            cancelled.store(true, Ordering::Release);
        });
        Ok(response.map(|()| Body::empty()))
    })
}

type Lease = Arc<tokio::sync::OwnedMutexGuard<()>>;

async fn exchange(
    upgrade: hyper::upgrade::OnUpgrade,
    service: &Arc<Service>,
    owner: &Lease,
    cancelled: &Arc<AtomicBool>,
) {
    let Ok(Ok(upgraded)) = timeout(IDLE, upgrade).await else {
        return;
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(FRAME))
        .max_frame_size(Some(FRAME))
        .write_buffer_size(0);
    let io = hyper_util::rt::TokioIo::new(upgraded);
    let mut socket = WebSocketStream::from_raw_socket(io, Role::Server, Some(config)).await;
    let login = {
        let (owner, service, cancelled) = (owner.clone(), service.clone(), cancelled.clone());
        tokio::task::spawn_blocking(move || {
            let _owner = owner;
            client(&service, &cancelled)
        })
    };
    let login = timeout(IDLE, login);
    tokio::pin!(login);
    let client = loop {
        tokio::select! {
            result = &mut login => break result.ok().and_then(Result::ok)
                .unwrap_or(Err("Could not read the ev server's dictation settings.")),
            message = socket.next() => match message {
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                _ => break Err("Wait for dictation to be ready before sending audio."),
            }
        }
    };
    let result = match client {
        Ok(client) => transcribe(&mut socket, &client, cancelled).await,
        Err(reason) => Err(reason),
    };
    let event = match result {
        Ok(text) => json!({"type":"final","text":text}),
        Err(reason) => json!({"type":"error","error":reason}),
    };
    if send(&mut socket, event).await.is_err() {
        return;
    }
    // Network.framework can handle a close before it delivers the
    // preceding text. Let the client close after reading the result.
    let receipt = timeout(Duration::from_secs(1), async {
        while let Some(Ok(frame)) = socket.next().await {
            if frame.is_close() {
                let _ = socket.flush().await;
                break;
            }
        }
    })
    .await;
    if receipt.is_err() {
        let _ = timeout(Duration::from_secs(1), socket.close(None)).await;
    }
}

fn client(service: &Service, cancel: &AtomicBool) -> Result<Client, Failure> {
    let policy = Policy::from_store(service.providers.clone()).map_err(|error| match error {
        ev_provider::Error::Io(_) | ev_provider::Error::Json(_) => {
            "Check the ev server's providers.json file."
        }
        _ => "Enable dictation with a Codex subscription in the ev server's provider settings.",
    })?;
    #[cfg(test)]
    if let Some(endpoint) = service.dictation.endpoint.get() {
        return Ok(ev_voice::transcription::fixture::client(*endpoint));
    }
    let login = Subscription::new(policy)
        .credentials(false, cancel)
        .map_err(|_| "Run codex login on the ev server, then try dictating again.")?;
    Ok(Client {
        credentials: Credentials {
            token: login.token,
            account_id: login.account,
        },
        endpoint: None,
    })
}

async fn send(socket: &mut Socket, event: Value) -> Result<(), Failure> {
    let text = event.to_string();
    timeout(
        Duration::from_secs(1),
        socket.send(Message::Text(text.into())),
    )
    .await
    .map_err(|_| "Dictation client stalled.")?
    .map_err(|_| "Dictation client disconnected.")
}

async fn transcribe(
    socket: &mut Socket,
    client: &Client,
    cancel: &AtomicBool,
) -> Result<String, Failure> {
    send(socket, json!({"type":"ready"})).await?;
    // Bound the backlog during provider setup. A full queue fails the
    // recording instead of silently dropping words or blocking cancellation.
    let (tx, audio) = mpsc::channel(1500);
    let mut input = Some(tx);
    let (latest, mut preview) = watch::channel(String::new());
    let stream = client.stream(audio, cancel, |text| {
        latest.send_replace(text);
    });
    tokio::pin!(stream);
    let mut remaining = u64::from(RATE) * 2 * MAX_RECORDING_DURATION.as_secs();
    let mut deadline = Instant::now() + IDLE;
    let limit = Instant::now() + MAX_RECORDING_DURATION + Duration::from_secs(30);
    loop {
        tokio::select! {
            result = &mut stream => return result.map_err(|_| "Codex could not finish dictation. Check your connection and Codex login."),
            () = sleep_until(deadline.min(limit)) => return Err("Dictation timed out. Try again."),
            Ok(()) = preview.changed() => {
                let text = preview.borrow_and_update().clone();
                send(socket, json!({"type":"preview","text":text})).await?;
            }
            frame = socket.next() => match frame {
                Some(Ok(Message::Binary(data))) if !data.is_empty() && data.len().is_multiple_of(2) => {
                    // An in-flight tap after finish cannot revoke the final.
                    let Some(tx) = &input else { continue };
                    let len = usize::try_from(remaining.min(data.len() as u64)).unwrap();
                    if len == 0 { continue }
                    remaining -= len as u64;
                    tx.try_send(Audio { pcm: data[..len].to_vec(), sample_rate: RATE })
                        .map_err(|_| "Dictation could not keep up with the microphone. Try again.")?;
                    deadline = Instant::now() + IDLE;
                }
                Some(Ok(Message::Text(text))) if text == "finish" => {
                    if input.take().is_some() {
                        deadline = Instant::now() + FINISH;
                    }
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Close(_))) | None => return Err("Dictation cancelled."),
                _ => return Err("Invalid dictation frame."),
            }
        }
    }
}

#[cfg(test)]
mod tests;
