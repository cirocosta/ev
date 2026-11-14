use super::*;
use crate::Client;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const SESSION: &str = r#"{"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{"id":"0123456789abcdef0123456789abcdef","cwd":"/w","settings":{"model":"m","permissions":"ask"}}}"#;
const INPUT: &str = r#"{"seq":2,"time":"2026-10-18T10:00:00Z","type":"input","input":{"id":"i1","text":"first","mode":"queue"}}"#;
const MESSAGE: &str = r#"{"seq":3,"time":"2026-10-18T10:00:00Z","type":"message","message":{"role":"user","text":"first","input":"i1"}}"#;
const LIVE: &str = r#"{"time":"2026-10-18T10:00:00Z","type":"live"}"#;
const CLOSE: &str = r#"{"seq":4,"time":"2026-10-18T10:00:00Z","type":"close"}"#;
const BAD: &str = r#"{"seq":3,"time":"2026-10-18T10:00:00Z","type":"turn.start","turn_start":7}"#;

/// Serves `responses` in turn, one connection each, and returns the
/// request lines it saw.
async fn scripted(responses: Vec<String>) -> (Transport, tokio::task::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let mut seen = Vec::new();
        for response in responses {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).await.unwrap();
                head.push(byte[0]);
            }
            let head = String::from_utf8(head).unwrap();
            seen.push(head.lines().next().unwrap().to_owned());
            stream.write_all(response.as_bytes()).await.unwrap();
        }
        seen
    });
    let client = Client::from_url(&format!("http://{address}"), "test").unwrap();
    (client.transport().unwrap(), task)
}

fn ok(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn refused(status: &str, code: &str) -> String {
    let body = format!("{{\"error\":\"no\",\"code\":\"{code}\"}}");
    format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

async fn run(transport: &Transport, after: u64) -> (Vec<Vec<Signal>>, Result<(), Error>) {
    let mut batches = Vec::new();
    let result = transport
        .follow_batches("s1", after, CancellationToken::new(), |batch| {
            batches.push(batch);
            std::future::ready(ControlFlow::Continue(()))
        })
        .await;
    (batches, result)
}

fn shown(batches: &[Vec<Signal>]) -> Vec<String> {
    batches
        .iter()
        .flatten()
        .map(|signal| match signal {
            Signal::Event(event) => format!("{}:{}", event.seq, event.kind),
            Signal::Lost(_) => "Lost".to_owned(),
            Signal::Unreadable(seq, _) => format!("Unreadable({seq})"),
            other => format!("{other:?}"),
        })
        .collect()
}

#[tokio::test]
async fn reconnects_from_the_cursor_and_ends_at_close() {
    let first = format!("{SESSION}\n{INPUT}\n{{\"seq\":3,\"ty");
    let second = format!("{INPUT}\n{MESSAGE}\n{LIVE}\n{CLOSE}\n");
    let (transport, server) = scripted(vec![ok(&first), ok(&second)]).await;
    let (batches, result) = run(&transport, 0).await;
    result.unwrap();
    assert_eq!(
        shown(&batches),
        [
            "Connected",
            "1:session",
            "2:input",
            "Lost",
            "Connected",
            "3:message",
            "0:live",
            "4:close",
        ]
    );
    // one callback for the whole read, not one for each frame.
    assert_eq!(batches[1].len(), 2);
    let seen = server.await.unwrap();
    assert!(seen[0].contains("after=0"), "{seen:?}");
    assert!(seen[1].contains("after=2"), "{seen:?}");
}

#[tokio::test]
async fn a_refused_cursor_resets_and_restarts_from_zero() {
    let body = format!("{SESSION}\n{INPUT}\n{MESSAGE}\n{CLOSE}\n");
    let (transport, server) = scripted(vec![refused("409 Conflict", "cursor"), ok(&body)]).await;
    let (batches, result) = run(&transport, 9).await;
    result.unwrap();
    assert_eq!(
        shown(&batches),
        [
            "Reset",
            "Connected",
            "1:session",
            "2:input",
            "3:message",
            "4:close"
        ]
    );
    let seen = server.await.unwrap();
    assert!(
        seen[0].contains("after=9") && seen[1].contains("after=0"),
        "{seen:?}"
    );
}

#[tokio::test]
async fn an_unknown_session_ends_the_follow_with_the_refusal() {
    let (transport, _server) = scripted(vec![refused("404 Not Found", "not_found")]).await;
    let (batches, result) = run(&transport, 0).await;
    assert_eq!(shown(&batches), Vec::<String>::new());
    assert_eq!(result.unwrap_err().code(), Some("not_found"));
}

#[tokio::test]
async fn an_unreadable_event_is_reported_and_passed() {
    let body = format!("{SESSION}\n{INPUT}\n{BAD}\n{CLOSE}\n");
    let (transport, _server) = scripted(vec![ok(&body)]).await;
    let (batches, result) = run(&transport, 0).await;
    result.unwrap();
    assert_eq!(
        shown(&batches),
        [
            "Connected",
            "1:session",
            "2:input",
            "Unreadable(3)",
            "4:close"
        ]
    );
}

#[tokio::test]
async fn the_live_frame_after_a_replays_close_is_delivered_before_the_end() {
    // the real server ends a replay with the `live` frame, after the close.
    let first = format!("{SESSION}\n{INPUT}\n{MESSAGE}\n{CLOSE}\n");
    let (transport, _server) = scripted(vec![ok(&format!("{first}{LIVE}\n"))]).await;
    let (batches, result) = run(&transport, 0).await;
    result.unwrap();
    assert_eq!(
        shown(&batches),
        [
            "Connected",
            "1:session",
            "2:input",
            "3:message",
            "4:close",
            "0:live"
        ]
    );
}
