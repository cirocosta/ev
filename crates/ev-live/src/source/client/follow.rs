//! One session's follow: route it to its machine, stream, and map what
//! the client reports to signals.

use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::Duration;

use ev_protocol::Jitter;
use tokio::sync::mpsc::Sender;
use tokio::time::{Instant, sleep};
use tokio_util::sync::CancellationToken;

use super::Inner;
use super::registry::Routed;
use crate::directory::SessionKey;
use crate::source::{Batch, Signal};

/// How long a follow waits for a machine that is not known before it
/// says so.
const UNKNOWN_AFTER: Duration = Duration::from_secs(10);
/// How often a follow of an unknown machine asks discovery again, at
/// most.
const ASK_EVERY: Duration = Duration::from_secs(2);
/// The wait before a follow tries again after the server refused it for
/// a reason a retry may not mend; the hub learns of it as `Lost`.
const REFUSED_WAIT: Duration = Duration::from_secs(5);

impl Inner {
    /// The route to `machine`, once the local server's discovery names it. `None` when `cancel` fires first or `out` is closed.
    /// After `UNKNOWN_AFTER` the folder is told once, through `out`, and
    /// the wait goes on.
    pub(super) async fn route(
        &self,
        machine: &str,
        cancel: &CancellationToken,
        out: &Sender<Batch>,
    ) -> Option<Routed> {
        let mut changes = self.registry.subscribe();
        let started = Instant::now();
        let mut said = false;
        loop {
            if let Some(route) = self.registry.routed(machine) {
                return Some(route);
            }
            tokio::select! {
                () = cancel.cancelled() => return None,
                _ = self.discover(ASK_EVERY) => {}
            }
            if let Some(route) = self.registry.routed(machine) {
                return Some(route);
            }
            if !said && started.elapsed() >= UNKNOWN_AFTER {
                said = true;
                let lost = Signal::Lost(self.registry.unknown(machine).into());
                let sent = tokio::select! {
                    () = cancel.cancelled() => false,
                    sent = out.send(Batch::now(vec![lost])) => sent.is_ok(),
                };
                if !sent {
                    return None;
                }
            }
            tokio::select! {
                () = cancel.cancelled() => return None,
                _ = changes.changed() => {}
                () = sleep(ASK_EVERY) => {}
            }
        }
    }
}

/// Follows `session` until cancelled, its `close` event, a missing
/// session, or the receiver of `out` is gone.
///
/// The follow holds a watch on its machine's endpoint generation. When
/// discovery moves the machine, the stream in flight is dropped and the
/// follow retains the cursor and lineage. A changed lineage resets the
/// folder before replay; a legacy stream resets on endpoint changes. A
/// batch advances the cursor only after `out` took it.
pub(super) async fn run(
    inner: Arc<Inner>,
    session: SessionKey,
    after: u64,
    cancel: CancellationToken,
    out: Sender<Batch>,
) {
    let Some(mut route) = inner.route(&session.machine, &cancel, &out).await else {
        return;
    };
    let mut cursor = ev_client::FollowCursor::new(after);
    let mut jitter = Jitter::new();
    let mut connected_once = false;
    loop {
        // state is the truth: a move that happened while no stream was
        // open (or whose wake was missed) shows here.
        if let Some((transport, generation)) = inner
            .registry
            .moved_since(&session.machine, route.generation)
        {
            cursor.endpoint_changed();
            (route.transport, route.generation) = (transport, generation);
            connected_once = false;
        }
        let transport = route.transport.clone();
        let generation = route.generation;
        let origin = inner
            .registry
            .follow_origin(&session.machine, route.generation);
        let stream = transport.follow_batches_resuming(
            &session.id,
            &mut cursor,
            cancel.clone(),
            |signals| {
                let mut batch = Batch::now(signals.into_iter().map(Signal::from).collect());
                // The first connection for another session on this route
                // shares the existing capability check. A reconnect may be
                // talking to a replacement server at the same address.
                let connected = matches!(batch.signals.first(), Some(Signal::Connected));
                let reset = matches!(batch.signals.first(), Some(Signal::Reset));
                let lost = matches!(batch.signals.first(), Some(Signal::Lost(_)));
                if reset || (connected_once && (connected || lost)) {
                    inner
                        .registry
                        .reset_capabilities(&session.machine, generation);
                }
                if reset || connected {
                    connected_once = connected;
                }
                if connected && let Some(origin) = &origin {
                    batch.signals.push(Signal::FollowOrigin(Arc::clone(origin)));
                }
                let (out, cancel) = (&out, &cancel);
                async move {
                    // awaiting a full channel is the back-pressure.
                    let sent = tokio::select! {
                        () = cancel.cancelled() => false,
                        sent = out.send(batch) => sent.is_ok(),
                    };
                    if sent {
                        ControlFlow::Continue(())
                    } else {
                        ControlFlow::Break(())
                    }
                }
            },
        );
        tokio::pin!(stream);
        let result = loop {
            tokio::select! {
                result = &mut stream => break Some(result),
                () = route.moved_wake() => {
                    if inner.registry.moved_since(&session.machine, route.generation).is_some() {
                        break None;
                    }
                }
            }
        };
        let Some(result) = result else {
            // the machine has a new endpoint: the loop head takes it.
            continue;
        };
        let error = match result {
            Ok(()) => return,
            Err(error) => error,
        };
        if error.code() == Some("not_found") {
            // the hub's supervisor starts the follow again.
            say(
                &out,
                &cancel,
                Signal::MissingReason(error.to_string().into()),
            )
            .await;
            return;
        }
        // another refusal: report it and ask again after a wait, which a
        // move of the machine ends.
        if !say(&out, &cancel, Signal::Lost(error.to_string().into())).await {
            return;
        }
        tokio::select! {
            () = cancel.cancelled() => return,
            () = route.moved_wake() => {}
            () = sleep(jitter.at_least(REFUSED_WAIT)) => {}
        }
    }
}

/// Sends one signal; whether it went.
async fn say(out: &Sender<Batch>, cancel: &CancellationToken, signal: Signal) -> bool {
    tokio::select! {
        () = cancel.cancelled() => false,
        sent = out.send(Batch::now(vec![signal])) => sent.is_ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ClientConfig, ClientSource};
    use ev_client::{Client, Endpoint, Server};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::{mpsc, oneshot};
    use tokio::time::timeout;

    async fn request(stream: TcpStream) -> (BufReader<TcpStream>, String) {
        let mut stream = BufReader::new(stream);
        let mut line = String::new();
        stream.read_line(&mut line).await.unwrap();
        let first = line.clone();
        loop {
            line.clear();
            assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
        }
        (stream, first)
    }

    fn server(endpoint: Endpoint) -> Server {
        Server {
            machine: "alpha".into(),
            client: Client::new(endpoint, "test"),
            local: true,
            host: None,
            build: String::new(),
        }
    }

    async fn moved_route(
        old_lineage: &'static str,
        lineage: &'static str,
        probes: &'static [u64],
        expect_reset: bool,
    ) {
        let old = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let new = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let old_server = server(Endpoint::Tcp(old.local_addr().unwrap().to_string()));
        let new_server = server(Endpoint::Tcp(new.local_addr().unwrap().to_string()));
        let source = ClientSource::new(ClientConfig::new("route-test"));
        source
            .inner
            .registry
            .found(vec![old_server], Instant::now());
        let (release, held) = oneshot::channel::<()>();
        let old_task = tokio::spawn(async move {
            let (stream, _) = old.accept().await.unwrap();
            let (mut stream, request) = request(stream).await;
            assert!(request.contains("after=0"));
            let body = "{\"seq\":1,\"time\":\"2026-01-01T00:00:00Z\",\"type\":\"session\",\"session\":{\"id\":\"s\",\"cwd\":\"/old\"}}\n";
            let header = if old_lineage.is_empty() {
                String::new()
            } else {
                format!("X-Ev-Lineage: {old_lineage}\r\n")
            };
            stream.get_mut().write_all(format!("HTTP/1.1 200 OK\r\n{header}Transfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n", body.len()).as_bytes()).await.unwrap();
            let _ = held.await;
        });
        let (path_tx, path_rx) = oneshot::channel();
        let new_task = tokio::spawn(async move {
            let first = "{\"seq\":1,\"time\":\"2026-01-01T00:00:00Z\",\"type\":\"session\",\"session\":{\"id\":\"s\",\"cwd\":\"/new\"}}\n";
            let tail = "{\"seq\":2,\"time\":\"2026-01-01T00:00:00Z\",\"type\":\"close\"}\n";
            let mut paths = Vec::new();
            for _ in probes {
                let (stream, _) = new.accept().await.unwrap();
                let (mut stream, request) = request(stream).await;
                let body = if request.contains("after=0") {
                    format!("{first}{tail}")
                } else {
                    tail.to_owned()
                };
                paths.push(request);
                let header = if lineage.is_empty() {
                    String::new()
                } else {
                    format!("X-Ev-Lineage: {lineage}\r\n")
                };
                let _ = stream.get_mut().write_all(format!("HTTP/1.1 200 OK\r\n{header}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
            }
            path_tx.send(paths).unwrap();
        });
        let cancel = CancellationToken::new();
        let (out, mut rx) = mpsc::channel(16);
        let task = tokio::spawn(run(
            Arc::clone(&source.inner),
            SessionKey::new("alpha", "s"),
            0,
            cancel,
            out,
        ));
        let mut seen = Vec::new();
        timeout(Duration::from_secs(3), async {
            while !seen
                .iter()
                .any(|s| matches!(s, Signal::Event(event) if event.seq == 1))
            {
                seen.extend(rx.recv().await.unwrap().signals);
            }
        })
        .await
        .unwrap();
        source
            .inner
            .registry
            .found(vec![new_server], Instant::now());
        timeout(Duration::from_secs(3), async {
            while let Some(batch) = rx.recv().await {
                seen.extend(batch.signals);
            }
        })
        .await
        .unwrap();
        task.await.unwrap();
        release.send(()).unwrap();
        old_task.await.unwrap();
        new_task.await.unwrap();
        let requests = path_rx.await.unwrap();
        for (request, after) in requests.iter().zip(probes) {
            assert!(
                request.contains(&format!("after={after} ")),
                "replacement requested at {request}"
            );
        }
        if expect_reset {
            let reset = seen
                .iter()
                .position(|s| matches!(s, Signal::Reset))
                .unwrap();
            let seqs = seen
                .iter()
                .enumerate()
                .filter(|(_, s)| matches!(s, Signal::Event(event) if event.seq == 1))
                .map(|(i, _)| i)
                .collect::<Vec<_>>();
            assert_eq!(seqs.len(), 2);
            assert!(seqs[0] < reset && reset < seqs[1]);
        } else {
            assert!(!seen.iter().any(|s| matches!(s, Signal::Reset)));
        }
    }

    #[tokio::test]
    async fn a_moved_route_with_same_lineage_retains_cursor() {
        moved_route("old", "old", &[1], false).await;
    }

    #[tokio::test]
    async fn a_moved_route_with_changed_lineage_resets() {
        moved_route("old", "new", &[1, 0], true).await;
    }

    #[tokio::test]
    async fn a_moved_legacy_route_resets_before_replay() {
        moved_route("", "", &[0], true).await;
    }

    #[tokio::test]
    async fn unchanged_route_reconnects_from_the_last_cursor() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = Endpoint::Tcp(listener.local_addr().unwrap().to_string());
        let registered = server(endpoint);
        let source = ClientSource::new(ClientConfig::new("route-test"));
        source
            .inner
            .registry
            .found(vec![registered.clone()], Instant::now());
        let worker = tokio::spawn(async move {
            let first = "{\"seq\":1,\"time\":\"2026-01-01T00:00:00Z\",\"type\":\"session\",\"session\":{\"id\":\"s\",\"cwd\":\"/old\"}}\n";
            let last = "{\"seq\":2,\"time\":\"2026-01-01T00:00:00Z\",\"type\":\"close\"}\n";
            for (after, body) in [(0, first), (1, last)] {
                let (stream, _) = listener.accept().await.unwrap();
                let (mut stream, head) = request(stream).await;
                assert!(head.contains(&format!("after={after} ")), "{head}");
                stream.get_mut().write_all(format!("HTTP/1.1 200 OK\r\nX-Ev-Lineage: same\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            }
        });
        let (out, mut rx) = mpsc::channel(16);
        let task = tokio::spawn(run(
            Arc::clone(&source.inner),
            SessionKey::new("alpha", "s"),
            0,
            CancellationToken::new(),
            out,
        ));
        let mut signals = Vec::new();
        timeout(Duration::from_secs(3), async {
            while let Some(batch) = rx.recv().await {
                signals.extend(batch.signals);
                if signals
                    .iter()
                    .any(|s| matches!(s, Signal::Event(event) if event.seq == 1))
                {
                    source
                        .inner
                        .registry
                        .found(vec![registered.clone()], Instant::now());
                }
            }
        })
        .await
        .unwrap();
        task.await.unwrap();
        worker.await.unwrap();
        assert!(!signals.iter().any(|s| matches!(s, Signal::Reset)));
        assert!(
            signals
                .iter()
                .any(|s| matches!(s, Signal::Event(event) if event.seq == 2))
        );
    }
}
