//! A scripted HTTP server for the tests of the async calls: it answers
//! each connection with the next canned response and reports what the
//! client sent.

use std::fmt::Write as _;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::{Client, Endpoint, Transport};

/// One request as the server read it.
pub(crate) struct Seen {
    pub(crate) head: String,
    pub(crate) body: String,
}

/// A server that answers each connection with the next of `replies`
/// (whole HTTP responses) and reports what it read.
pub(crate) async fn serve(
    replies: Vec<String>,
) -> (
    Transport,
    tokio::sync::mpsc::UnboundedReceiver<Seen>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        for reply in replies {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut read = Vec::new();
            let (head, body) = loop {
                let mut chunk = [0u8; 4096];
                let n = stream.read(&mut chunk).await.unwrap();
                assert_ne!(n, 0, "the client closed before it finished");
                read.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&read).into_owned();
                let Some((head, body)) = text.split_once("\r\n\r\n") else {
                    continue;
                };
                let wanted: usize = head
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length: ")?
                            .parse()
                            .ok()
                    })
                    .unwrap_or(0);
                if body.len() >= wanted {
                    break (head.to_owned(), body.to_owned());
                }
            };
            tx.send(Seen { head, body }).unwrap();
            stream.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    let client = Client::new(Endpoint::Tcp(address.to_string()), "test");
    (client.transport().unwrap(), rx, task)
}

pub(crate) fn ok(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

pub(crate) fn refused(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

/// A 200 answer that sends each of `parts` as its own chunk of the
/// body, so the client reads at least these boundaries.
pub(crate) fn chunked(parts: &[&str]) -> String {
    let mut body = String::new();
    for part in parts {
        let _ = write!(body, "{:x}\r\n{part}\r\n", part.len());
    }
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n{body}0\r\n\r\n"
    )
}
