//! Lossless, cancellable journal following for backend consumers.
use crate::follow::{Backoff, FIRST_DELAY, Lineage, MAX_DELAY, refused, response_lineage};
use crate::{Client, Endpoint, Error, Signal};
use ev_protocol::{Event, Jitter, TYPE_CLOSE, TYPE_PING};
use serde_json::Value;
use std::{future::Future, io, ops::ControlFlow, time::Duration};
use tokio_util::sync::CancellationToken;
const MAX_LINE: usize = crate::MAX_EVENT_LINE;
// reuse ordinary split lines without retaining a one-off large record.
const MAX_REUSED_LINE: usize = 64 << 10;
pub(crate) const HEAD_WAIT: Duration = Duration::from_secs(30);
pub(crate) const IDLE_WAIT: Duration = Duration::from_secs(45);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionStatus {
    Connected,
    Lost(String),
}

enum Outcome {
    Finished,
    Reconnect,
    ConsumerFailed(Error),
}
/// What the follow checks about a decoded frame before delivering it.
struct Head {
    seq: u64,
    /// A kind the server sends live, without a sequence.
    live: bool,
    close: bool,
}
impl Head {
    fn new(seq: u64, kind: &str) -> Self {
        Self {
            seq,
            live: matches!(
                kind,
                "live"
                    | "ping"
                    | "control"
                    | "status"
                    | "activity"
                    | "text"
                    | "partial"
                    | "state"
                    | "child.activity"
            ),
            close: kind == TYPE_CLOSE,
        }
    }
}
fn raw_frame(line: &[u8]) -> Result<(Value, Head), Error> {
    let event: Value =
        serde_json::from_slice(line).map_err(|error| Error::Decode(error.to_string()))?;
    let kind = event
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Decode("remote event lacks a type".into()))?;
    let head = Head::new(
        event.get("seq").and_then(Value::as_u64).unwrap_or_default(),
        kind,
    );
    Ok((event, head))
}
/// Decodes an event straight from the line; only a line that is not an
/// event is parsed again, to tell a durable event this client cannot
/// read from a malformed frame.
fn signal_frame(line: &[u8]) -> Result<(Signal, Head), Error> {
    match serde_json::from_slice::<Box<Event>>(line) {
        Ok(event) => {
            let head = Head::new(event.seq, &event.kind);
            let signal = if event.kind == TYPE_PING {
                Signal::KeepAlive
            } else {
                Signal::Event(event)
            };
            Ok((signal, head))
        }
        Err(error) => {
            let (event, head) = raw_frame(line)?;
            let signal = if event["type"] == TYPE_PING {
                Signal::KeepAlive
            } else if head.seq > 0 {
                Signal::Unreadable(head.seq, error.to_string())
            } else {
                return Err(Error::Decode(error.to_string()));
            };
            Ok((signal, head))
        }
    }
}
impl Client {
    /// Follow complete raw events, reconnecting from the last accepted sequence.
    /// A rejected cursor or changed lineage is fatal: authoritative consumers
    /// cannot reset history. The first cursor is unpinned; a successful stream
    /// must name its lineage.
    /// Cancellation drops pending reads and callback admission before returning.
    pub async fn follow_raw<F, Fut>(
        &self,
        session: &str,
        after: u64,
        cancel: CancellationToken,
        handle: F,
    ) -> Result<(), Error>
    where
        F: FnMut(Value) -> Fut,
        Fut: Future<Output = Result<ControlFlow<()>, Error>>,
    {
        self.follow_frames(session, after, cancel, raw_frame, handle, |_| {}, pace())
            .await
    }

    /// Follows as [`Client::follow_raw`] does, decoding each frame once as
    /// [`Signal::Event`]. Keep-alives arrive as [`Signal::KeepAlive`] and a
    /// durable event this client cannot read as [`Signal::Unreadable`];
    /// connection changes go to `status` without inventing journal frames.
    /// The synchronous `status` must not block.
    pub async fn follow_events_with_status<F, Fut, S>(
        &self,
        session: &str,
        after: u64,
        cancel: CancellationToken,
        handle: F,
        status: S,
    ) -> Result<(), Error>
    where
        F: FnMut(Signal) -> Fut,
        Fut: Future<Output = Result<ControlFlow<()>, Error>>,
        S: FnMut(ConnectionStatus),
    {
        self.follow_frames(session, after, cancel, signal_frame, handle, status, pace())
            .await
    }

    /// Follows as its callers say, waiting before each reconnect what
    /// `backoff` gives through `sleep`, which a test scripts.
    #[allow(clippy::too_many_arguments)] // the pace is one more thing a test replaces.
    async fn follow_frames<T, D, F, Fut, S, W, Wait>(
        &self,
        session: &str,
        mut after: u64,
        cancel: CancellationToken,
        mut decode: D,
        mut handle: F,
        mut status: S,
        (mut backoff, mut sleep): (Backoff, W),
    ) -> Result<(), Error>
    where
        D: FnMut(&[u8]) -> Result<(T, Head), Error>,
        F: FnMut(T) -> Fut,
        Fut: Future<Output = Result<ControlFlow<()>, Error>>,
        S: FnMut(ConnectionStatus),
        W: FnMut(Duration) -> Wait,
        Wait: Future<Output = ()>,
    {
        if session.is_empty() || !session.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Err(Error::Invalid("invalid session ID".into()));
        }
        let (http, origin, token) = transport(self.endpoint())?;
        let mut reconnecting = after > 0;
        let mut lineage = Lineage::default();
        loop {
            let connection = follow_once(
                &http,
                &origin,
                &token,
                self.id(),
                session,
                &mut after,
                &mut lineage,
                reconnecting,
                &cancel,
                &mut decode,
                &mut handle,
                &mut status,
            );
            let result =
                tokio::select! {()=cancel.cancelled()=>return Ok(()),result=connection=>result};
            match result {
                Ok(Outcome::Finished) => return Ok(()),
                Ok(Outcome::Reconnect) => {
                    backoff.reset();
                    status(ConnectionStatus::Lost(
                        "event stream ended; reconnecting".into(),
                    ));
                }
                Err(error @ (Error::Io(_) | Error::Refused { .. })) if !refused(&error) => {
                    status(ConnectionStatus::Lost(error.to_string()));
                }
                Ok(Outcome::ConsumerFailed(error)) | Err(error) => return Err(error),
            }
            tokio::select! {()=cancel.cancelled()=>return Ok(()),()=sleep(backoff.wait())=>{}}
            reconnecting = true;
        }
    }
}
/// How a follow waits before it reconnects: the backoff of the blocking
/// follow, on the runtime's clock.
fn pace() -> (Backoff, fn(Duration) -> tokio::time::Sleep) {
    (
        Backoff::new(FIRST_DELAY, MAX_DELAY, Jitter::new()),
        tokio::time::sleep,
    )
}
pub(crate) fn builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .pool_max_idle_per_host(2)
}
// its own client: pooled connections belong to the runtime that opened them.
fn transport(endpoint: &Endpoint) -> Result<(reqwest::Client, String, String), Error> {
    let builder = builder();
    let (builder, origin, token) = match endpoint {
        Endpoint::Socket(path) => (
            builder.unix_socket(path.clone()),
            "http://localhost".into(),
            String::new(),
        ),
        Endpoint::Tcp(address) => (builder, format!("http://{address}"), String::new()),
        Endpoint::Remote { url, token } => (builder, url.clone(), token.clone()),
    };
    Ok((builder.build().map_err(network_error)?, origin, token))
}
#[allow(clippy::too_many_arguments)] // transport identity and cursor belong to the same connection attempt.
async fn follow_once<T, D, F, Fut, S>(
    http: &reqwest::Client,
    origin: &str,
    token: &str,
    identity: &str,
    session: &str,
    after: &mut u64,
    lineage: &mut Lineage,
    reconnecting: bool,
    cancel: &CancellationToken,
    decode: &mut D,
    handle: &mut F,
    status: &mut S,
) -> Result<Outcome, Error>
where
    D: FnMut(&[u8]) -> Result<(T, Head), Error>,
    F: FnMut(T) -> Fut,
    Fut: Future<Output = Result<ControlFlow<()>, Error>>,
    S: FnMut(ConnectionStatus),
{
    let mut request = http
        .get(format!(
            "{origin}/v1/sessions/{session}/events?after={after}"
        ))
        .header("X-Ev-Client", identity)
        .header("Accept", "application/x-ndjson");
    if !token.is_empty() {
        request = request.bearer_auth(token);
    }
    let mut response = tokio::time::timeout(HEAD_WAIT, request.send())
        .await
        .map_err(|_| timeout_error())?
        .map_err(network_error)?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(refusal(response).await?);
    }
    if !lineage.accept(*after, response_lineage(response.headers())?) {
        return Err(Error::Invalid("event stream lineage changed".into()));
    }
    status(ConnectionStatus::Connected);
    let mut line = Vec::new();
    let mut replay_boundary = reconnecting;
    loop {
        let chunk = tokio::time::timeout(IDLE_WAIT, response.chunk())
            .await
            .map_err(|_| timeout_error())?
            .map_err(network_error)?;
        let Some(chunk) = chunk else {
            return Ok(Outcome::Reconnect);
        };
        for part in chunk.split_inclusive(|byte| *byte == b'\n') {
            if line.len() + part.len() > MAX_LINE {
                return Err(Error::Decode(
                    "remote event exceeds the maximum frame size".into(),
                ));
            }
            let complete = part.last() == Some(&b'\n');
            // a whole line inside the chunk is decoded where it lies.
            let frame = if line.is_empty() && complete {
                part
            } else {
                line.extend_from_slice(part);
                if !complete {
                    continue;
                }
                &line
            };
            if !frame.trim_ascii().is_empty() {
                let (item, head) = decode(frame)?;
                if admit(&head, *after, &mut replay_boundary)? {
                    let result = tokio::select! {()=cancel.cancelled()=>return Ok(Outcome::Finished),result=handle(item)=>match result{Ok(flow)=>flow,Err(error)=>return Ok(Outcome::ConsumerFailed(error))}};
                    if head.seq > 0 {
                        *after = head.seq;
                    }
                    if result.is_break() || (head.seq > 0 && head.close) {
                        return Ok(Outcome::Finished);
                    }
                }
            }
            if line.capacity() > MAX_REUSED_LINE {
                line = Vec::new();
            } else {
                line.clear();
            }
        }
    }
}
/// Whether to deliver a frame: a reconnect skips the replay up to `after`,
/// and other sequences must follow it without gaps.
fn admit(head: &Head, after: u64, replay_boundary: &mut bool) -> Result<bool, Error> {
    if head.seq > 0 {
        if *replay_boundary && head.seq <= after {
            return Ok(false);
        }
        if after.checked_add(1) != Some(head.seq) {
            return Err(Error::Decode(format!("event {} after {after}", head.seq)));
        }
        *replay_boundary = false;
    } else if !head.live {
        return Err(Error::Decode(
            "durable remote event lacks a sequence".into(),
        ));
    }
    Ok(true)
}
pub(crate) async fn refusal(mut response: reqwest::Response) -> Result<Error, Error> {
    let status = response.status().as_u16();
    let mut bytes = Vec::new();
    while let Some(chunk) = tokio::time::timeout(IDLE_WAIT, response.chunk())
        .await
        .map_err(|_| timeout_error())?
        .map_err(network_error)?
    {
        if bytes.len() + chunk.len() > 64 << 10 {
            return Err(Error::Decode("remote refusal exceeds 64 KiB".into()));
        }
        bytes.extend_from_slice(&chunk);
    }
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok(Error::Refused {
        status,
        reason: body
            .get("reason")
            .and_then(Value::as_str)
            .map(str::to_owned),
        code: body
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .into(),
        text: body
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("remote event stream was refused")
            .into(),
    })
}
pub(crate) fn network_error(error: reqwest::Error) -> Error {
    Error::Io(io::Error::other(error.without_url()))
}
pub(crate) fn timeout_error() -> Error {
    Error::Io(io::Error::new(
        io::ErrorKind::TimedOut,
        "remote event stream timed out",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        sync::mpsc,
    };
    fn response(body: &str) -> Vec<u8> {
        format!("HTTP/1.1 200 OK\r\nX-Ev-Lineage: same\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).into_bytes()
    }
    async fn scripted(
        responses: Vec<Vec<u8>>,
    ) -> (Client, mpsc::Receiver<String>, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (tx, rx) = mpsc::channel(responses.len().max(1));
        let task = tokio::spawn(async move {
            for response in responses {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).await.unwrap();
                    head.push(byte[0]);
                    assert!(head.len() < 8192);
                }
                tx.send(String::from_utf8(head).unwrap()).await.unwrap();
                stream.write_all(&response).await.unwrap();
            }
        });
        (
            Client::remote(
                &format!("http://{address}"),
                "fixture-token",
                "voice-observer",
            )
            .unwrap(),
            rx,
            task,
        )
    }
    #[tokio::test]
    async fn missing_lineage_refuses_before_raw_follow_delivery() {
        let reply =
            String::from_utf8(response(""))
                .unwrap()
                .replacen("X-Ev-Lineage: same\r\n", "", 1);
        let (client, _requests, server) = scripted(vec![reply.into_bytes()]).await;
        let mut delivered = false;
        let result = client
            .follow_raw("s", 0, CancellationToken::new(), |_| {
                delivered = true;
                std::future::ready(Ok(ControlFlow::Break(())))
            })
            .await;
        assert!(matches!(result, Err(Error::Invalid(_))));
        assert!(!delivered);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn changed_lineage_stops_authoritative_follow_before_replay() {
        let named = |body: &str, lineage: &str| {
            let reply = String::from_utf8(response(body)).unwrap();
            reply
                .replacen("X-Ev-Lineage: same", &format!("X-Ev-Lineage: {lineage}"), 1)
                .into_bytes()
        };
        let (client, mut requests, server) = scripted(vec![
            named("{\"seq\":1,\"type\":\"session\"}\n", "old"),
            named("{\"seq\":2,\"type\":\"close\"}\n", "new"),
        ])
        .await;
        let mut events = Vec::new();
        let mut statuses = Vec::new();
        let error = client
            .follow_frames(
                "s",
                0,
                CancellationToken::new(),
                raw_frame,
                |event| {
                    events.push(event);
                    std::future::ready(Ok(ControlFlow::Continue(())))
                },
                |status| statuses.push(status),
                pace(),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("lineage changed"));
        assert_eq!(events.len(), 1);
        assert!(matches!(
            statuses.as_slice(),
            [ConnectionStatus::Connected, ConnectionStatus::Lost(_)]
        ));
        assert!(requests.recv().await.unwrap().contains("after=0"));
        assert!(requests.recv().await.unwrap().contains("after=1"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn remote_stream_refusal_preserves_reason() {
        let body = r#"{"code":"conflict","error":"turn changed","reason":"steer_turn_mismatch"}"#;
        let reply = format!(
            "HTTP/1.1 409 Conflict\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let (client, _requests, server) = scripted(vec![reply.into_bytes()]).await;
        let error = client
            .follow_frames(
                "s",
                0,
                CancellationToken::new(),
                raw_frame,
                |_| std::future::ready(Ok(ControlFlow::Continue(()))),
                |_| {},
                pace(),
            )
            .await
            .unwrap_err();
        assert_eq!(error.reason(), Some("steer_turn_mismatch"));
        assert_eq!(error.code(), Some("conflict"));
        assert_eq!(error.to_string(), "turn changed (409)");
        server.await.unwrap();
    }
    #[tokio::test]
    async fn reconnect_resumes_after_last_admitted_event_without_partial_or_duplicate_replay() {
        let first = "{\"seq\":1,\"type\":\"session\"}\n{\"type\":\"live\"}\n{\"seq\":2,\"type\":\"input\"}\n{\"seq\":3,\"type\":";
        let second = "{\"seq\":2,\"type\":\"input\"}\n{\"seq\":3,\"type\":\"message\"}\n{\"type\":\"live\"}\n{\"seq\":4,\"type\":\"close\"}\n";
        let (client, mut requests, server) =
            scripted(vec![response(first), response(second)]).await;
        let mut sequences = Vec::new();
        let mut statuses = Vec::new();
        client
            .follow_frames(
                "s",
                0,
                CancellationToken::new(),
                raw_frame,
                |event| {
                    if let Some(sequence) = event["seq"].as_u64() {
                        sequences.push(sequence);
                    }
                    std::future::ready(Ok(ControlFlow::Continue(())))
                },
                |status| statuses.push(status),
                pace(),
            )
            .await
            .unwrap();
        assert_eq!(sequences, [1, 2, 3, 4]);
        assert!(matches!(
            statuses.as_slice(),
            [
                ConnectionStatus::Connected,
                ConnectionStatus::Lost(_),
                ConnectionStatus::Connected
            ]
        ));
        let initial = requests.recv().await.unwrap();
        let reconnect = requests.recv().await.unwrap();
        assert!(initial.starts_with("GET /v1/sessions/s/events?after=0 "));
        assert!(reconnect.starts_with("GET /v1/sessions/s/events?after=2 "));
        assert!(
            initial
                .to_lowercase()
                .contains("authorization: bearer fixture-token")
        );
        assert!(!initial.to_lowercase().contains("origin:"));
        server.await.unwrap();
    }
    /// The waits before reconnects are what the follow's backoff draws:
    /// they grow while attempts fail and start again after a stream that
    /// ended without an error. The waits are recorded, not slept.
    #[tokio::test]
    async fn reconnects_wait_what_the_backoff_draws() {
        let cut =
            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
        let (client, _requests, server) = scripted(vec![
            response("{\"seq\":1,\"type\":\"session\"}\n"),
            cut.to_vec(),
            response("{\"seq\":2,\"type\":\"input\"}\n"),
            response("{\"seq\":3,\"type\":\"close\"}\n"),
        ])
        .await;
        let mut waits = Vec::new();
        client
            .follow_frames(
                "s",
                0,
                CancellationToken::new(),
                raw_frame,
                |_| std::future::ready(Ok(ControlFlow::Continue(()))),
                |_| {},
                (
                    Backoff::new(FIRST_DELAY, MAX_DELAY, Jitter::seeded(3)),
                    |wait| {
                        waits.push(wait);
                        std::future::ready(())
                    },
                ),
            )
            .await
            .unwrap();
        // the stream ended, a proxy refused, and the stream ended again.
        let mut same = Backoff::new(FIRST_DELAY, MAX_DELAY, Jitter::seeded(3));
        let (first, second) = (same.wait(), same.wait());
        same.reset();
        assert_eq!(waits, [first, second, same.wait()]);
        assert!((FIRST_DELAY..2 * FIRST_DELAY).contains(&waits[0]));
        assert!((2 * FIRST_DELAY..4 * FIRST_DELAY).contains(&waits[1]));
        assert!((FIRST_DELAY..2 * FIRST_DELAY).contains(&waits[2]));
        server.await.unwrap();
    }
    #[tokio::test]
    async fn consumer_io_failure_is_fatal_and_is_not_retried_as_network_failure() {
        let (client, _requests, server) =
            scripted(vec![response("{\"seq\":1,\"type\":\"session\"}\n")]).await;
        let result = tokio::time::timeout(
            Duration::from_millis(500),
            client.follow_raw("s", 0, CancellationToken::new(), |_| {
                std::future::ready(Err(Error::Io(io::Error::other(
                    "fixture consumer write failed",
                ))))
            }),
        )
        .await
        .unwrap();
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("fixture consumer write failed")
        );
        server.await.unwrap();
    }
    #[tokio::test]
    async fn rejected_cursor_is_fatal_and_never_resets_the_authoritative_consumer() {
        let body = r#"{"code":"cursor","error":"the log is shorter"}"#;
        let response = format!(
            "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes();
        let (client, mut requests, server) = scripted(vec![response]).await;
        let error = client
            .follow_raw("s", 8, CancellationToken::new(), |_| {
                std::future::ready(Ok(ControlFlow::Continue(())))
            })
            .await
            .unwrap_err();
        assert_eq!(error.code(), Some("cursor"));
        assert!(requests.recv().await.unwrap().contains("after=8"));
        server.await.unwrap();
    }
    #[tokio::test]
    async fn gaps_and_duplicates_inside_a_connection_are_not_silently_skipped() {
        for next in [1, 3] {
            let body = format!(
                "{{\"seq\":1,\"type\":\"session\"}}\n{{\"seq\":{next},\"type\":\"message\"}}\n"
            );
            let (client, _requests, server) = scripted(vec![response(&body)]).await;
            let error = client
                .follow_raw("s", 0, CancellationToken::new(), |_| {
                    std::future::ready(Ok(ControlFlow::Continue(())))
                })
                .await
                .unwrap_err();
            assert!(matches!(error, Error::Decode(_)));
            server.await.unwrap();
        }
    }
    #[tokio::test]
    async fn cancellation_closes_a_stalled_socket_and_joins_without_waiting_for_keepalive() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = Client::new(
            Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "voice-observer",
        );
        let (ready, started) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            while !bytes.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).await.unwrap();
                bytes.push(byte[0]);
            }
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nX-Ev-Lineage: same\r\nTransfer-Encoding: chunked\r\n\r\n",
                )
                .await
                .unwrap();
            let _ = ready.send(());
            let mut byte = [0];
            let closed = tokio::time::timeout(Duration::from_secs(1), stream.read(&mut byte))
                .await
                .unwrap();
            // canceling before all response bytes are consumed may reset TCP on macOS.
            assert!(
                matches!(closed, Ok(0))
                    || closed
                        .is_err_and(|error| error.kind() == std::io::ErrorKind::ConnectionReset)
            );
        });
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let follow = tokio::spawn(async move {
            client
                .follow_raw("s", 0, token, |_| {
                    std::future::ready(Ok(ControlFlow::Continue(())))
                })
                .await
        });
        started.await.unwrap();
        cancel.cancel();
        tokio::time::timeout(Duration::from_millis(250), follow)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        server.await.unwrap();
    }
    #[tokio::test]
    async fn cancellation_interrupts_callback_backpressure() {
        let (client, _requests, server) =
            scripted(vec![response("{\"seq\":1,\"type\":\"session\"}\n")]).await;
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let (ready, mut admitted) = mpsc::channel(1);
        let task = tokio::spawn(async move {
            client
                .follow_raw("s", 0, token, move |_| {
                    let ready = ready.clone();
                    async move {
                        ready.send(()).await.unwrap();
                        std::future::pending::<Result<ControlFlow<()>, Error>>().await
                    }
                })
                .await
        });
        admitted.recv().await.unwrap();
        cancel.cancel();
        tokio::time::timeout(Duration::from_millis(250), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        server.await.unwrap();
    }
}

#[cfg(test)]
mod frame_tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    #[test]
    fn events_decode_once_and_unreadable_ones_keep_their_sequence() {
        let (signal, head) =
            signal_frame(br#"{"seq":3,"type":"close","time":"2026-01-01T00:00:00Z"}"#).unwrap();
        assert!(matches!(signal, Signal::Event(event) if event.seq == 3));
        assert!(head.close && !head.live);
        let (signal, head) = signal_frame(br#"{"type":"ping"}"#).unwrap();
        assert_eq!(signal, Signal::KeepAlive);
        assert!(head.live && head.seq == 0);
        let (signal, _) = signal_frame(br#"{"seq":4,"type":"message","time":1}"#).unwrap();
        assert!(matches!(signal, Signal::Unreadable(4, _)));
        for frame in [
            &br#"{"type":"text","time":1}"#[..],
            br#"{"seq":4,"time":1}"#,
            b"not json",
        ] {
            assert!(matches!(signal_frame(frame), Err(Error::Decode(_))));
        }
    }
    #[tokio::test]
    async fn lines_split_across_chunks_are_joined_at_any_size() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = Client::new(
            Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "observer",
        );
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            while !bytes.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).await.unwrap();
                bytes.push(byte[0]);
            }
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nX-Ev-Lineage: same\r\nTransfer-Encoding: chunked\r\n\r\n",
                )
                .await
                .unwrap();
            let large = format!(
                "{{\"seq\":1,\"type\":\"session\",\"pad\":\"{}",
                "x".repeat(MAX_REUSED_LINE)
            );
            for part in [
                large.as_str(),
                "\"}\n{\"seq\":2,\"type\":\"input\"}\n{\"seq\":3,",
                "\"type\":\"close\"}\n",
            ] {
                stream
                    .write_all(format!("{:x}\r\n{part}\r\n", part.len()).as_bytes())
                    .await
                    .unwrap();
                stream.flush().await.unwrap();
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            stream.write_all(b"0\r\n\r\n").await.unwrap();
        });
        let mut seen = Vec::new();
        client
            .follow_raw("s", 0, CancellationToken::new(), |event| {
                seen.push((
                    event["seq"].as_u64().unwrap(),
                    event.get("pad").and_then(Value::as_str).map(str::len),
                ));
                std::future::ready(Ok(ControlFlow::Continue(())))
            })
            .await
            .unwrap();
        assert_eq!(seen, [(1, Some(MAX_REUSED_LINE)), (2, None), (3, None)]);
        server.await.unwrap();
    }
}

#[cfg(test)]
mod workload_perf;
