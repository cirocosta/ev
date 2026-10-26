//! Lossless, cancellable journal following for backend consumers.
use crate::{Client, Endpoint, Error};
use serde_json::Value;
use std::{future::Future, io, ops::ControlFlow, time::Duration};
use tokio_util::sync::CancellationToken;
const FIRST_DELAY: Duration = Duration::from_millis(200);
const MAX_DELAY: Duration = Duration::from_secs(5);
const MAX_LINE: usize = crate::MAX_EVENT_LINE;
const HEAD_WAIT: Duration = Duration::from_secs(30);
const IDLE_WAIT: Duration = Duration::from_secs(45);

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
impl Client {
    /// Follow complete raw events, reconnecting from the last accepted sequence.
    /// A rejected cursor is fatal: authoritative consumers cannot reset history.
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
        self.follow_raw_with_status(session, after, cancel, handle, |_| {})
            .await
    }

    /// Follows raw events and reports connection changes without inventing
    /// journal frames. The synchronous status callback must not block.
    pub async fn follow_raw_with_status<F, Fut, S>(
        &self,
        session: &str,
        mut after: u64,
        cancel: CancellationToken,
        mut handle: F,
        mut status: S,
    ) -> Result<(), Error>
    where
        F: FnMut(Value) -> Fut,
        Fut: Future<Output = Result<ControlFlow<()>, Error>>,
        S: FnMut(ConnectionStatus),
    {
        if session.is_empty() || !session.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Err(Error::Invalid("invalid session ID".into()));
        }
        let (http, origin, token) = transport(self.endpoint())?;
        let mut delay = FIRST_DELAY;
        let mut reconnecting = after > 0;
        loop {
            let connection = follow_once(
                &http,
                &origin,
                &token,
                self.id(),
                session,
                &mut after,
                reconnecting,
                &cancel,
                &mut handle,
                &mut status,
            );
            let result =
                tokio::select! {()=cancel.cancelled()=>return Ok(()),result=connection=>result};
            match result {
                Ok(Outcome::Finished) => return Ok(()),
                Ok(Outcome::Reconnect) => {
                    delay = FIRST_DELAY;
                    status(ConnectionStatus::Lost(
                        "event stream ended; reconnecting".into(),
                    ));
                }
                Err(
                    error @ (Error::Io(_)
                    | Error::Refused {
                        status: 408 | 429 | 502 | 503 | 504,
                        ..
                    }),
                ) => status(ConnectionStatus::Lost(error.to_string())),
                Ok(Outcome::ConsumerFailed(error)) | Err(error) => return Err(error),
            }
            tokio::select! {()=cancel.cancelled()=>return Ok(()),()=tokio::time::sleep(delay)=>{}}
            reconnecting = true;
            delay = (delay * 2).min(MAX_DELAY);
        }
    }
}
fn transport(endpoint: &Endpoint) -> Result<(reqwest::Client, String, String), Error> {
    let builder = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .pool_max_idle_per_host(2);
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
async fn follow_once<F, Fut, S>(
    http: &reqwest::Client,
    origin: &str,
    token: &str,
    identity: &str,
    session: &str,
    after: &mut u64,
    reconnecting: bool,
    cancel: &CancellationToken,
    handle: &mut F,
    status: &mut S,
) -> Result<Outcome, Error>
where
    F: FnMut(Value) -> Fut,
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
            line.extend_from_slice(part);
            if part.last() != Some(&b'\n') {
                continue;
            }
            if !line.trim_ascii().is_empty() {
                let event: Value = serde_json::from_slice(&line)
                    .map_err(|error| Error::Decode(error.to_string()))?;
                let kind = event
                    .get("type")
                    .and_then(Value::as_str)
                    .ok_or_else(|| Error::Decode("remote event lacks a type".into()))?;
                let sequence = event.get("seq").and_then(Value::as_u64).unwrap_or_default();
                if sequence > 0 {
                    if replay_boundary && sequence <= *after {
                        line.clear();
                        continue;
                    }
                    if after.checked_add(1) != Some(sequence) {
                        return Err(Error::Decode(format!("event {sequence} after {after}")));
                    }
                    replay_boundary = false;
                } else if !matches!(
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
                ) {
                    return Err(Error::Decode(
                        "durable remote event lacks a sequence".into(),
                    ));
                }
                let closed = sequence > 0 && kind == "close";
                let result = tokio::select! {()=cancel.cancelled()=>return Ok(Outcome::Finished),result=handle(event)=>match result{Ok(flow)=>flow,Err(error)=>return Ok(Outcome::ConsumerFailed(error))}};
                if sequence > 0 {
                    *after = sequence;
                }
                if result.is_break() || closed {
                    return Ok(Outcome::Finished);
                }
            }
            line.clear();
        }
    }
}
async fn refusal(mut response: reqwest::Response) -> Result<Error, Error> {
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
fn network_error(error: reqwest::Error) -> Error {
    Error::Io(io::Error::other(error.without_url()))
}
fn timeout_error() -> Error {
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
        format!("HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).into_bytes()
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
    async fn reconnect_resumes_after_last_admitted_event_without_partial_or_duplicate_replay() {
        let first = "{\"seq\":1,\"type\":\"session\"}\n{\"type\":\"live\"}\n{\"seq\":2,\"type\":\"input\"}\n{\"seq\":3,\"type\":";
        let second = "{\"seq\":2,\"type\":\"input\"}\n{\"seq\":3,\"type\":\"message\"}\n{\"type\":\"live\"}\n{\"seq\":4,\"type\":\"close\"}\n";
        let (client, mut requests, server) =
            scripted(vec![response(first), response(second)]).await;
        let mut sequences = Vec::new();
        let mut statuses = Vec::new();
        client
            .follow_raw_with_status(
                "s",
                0,
                CancellationToken::new(),
                |event| {
                    if let Some(sequence) = event["seq"].as_u64() {
                        sequences.push(sequence);
                    }
                    std::future::ready(Ok(ControlFlow::Continue(())))
                },
                |status| statuses.push(status),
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
                .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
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
mod admission_tests {
    use super::*;
    #[tokio::test]
    async fn consumer_io_failure_is_fatal_and_is_not_retried_as_network_failure() {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };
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
            let body = "{\"seq\":1,\"type\":\"session\"}\n";
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        });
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
}
