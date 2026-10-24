use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::TcpListener;
use std::ops::ControlFlow;
use std::sync::atomic::AtomicBool;
use std::thread;
use std::time::Duration;

use super::{Client, NotifySignal};
use crate::Endpoint;

#[test]
fn cancellation_before_connect_opens_no_stream() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let client = Client::new(
        Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "test",
    );
    client
        .follow_notifications_until(&AtomicBool::new(true), |_| {
            panic!("cancelled follow delivered a signal")
        })
        .unwrap();
    assert!(
        matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
    );
}

fn delivery_and_reconnect(cancellable: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = Client::new(
        Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "test",
    );
    let notification = serde_json::json!({
        "id":"notice", "kind":"approval", "level":"normal", "title":"Choose",
        "created":"2026-10-24T00:00:00Z", "updated":"2026-10-24T00:00:00Z",
    });
    let worker = thread::spawn(move || {
        for frames in [
            vec![
                serde_json::json!({"type":"snapshot","notifications":[]}),
                serde_json::json!({"type":"ping"}),
                serde_json::json!({"type":"upsert","notification":notification}),
            ],
            vec![
                serde_json::json!({"type":"snapshot","notifications":[notification]}),
                serde_json::json!({"type":"ping"}),
                serde_json::json!({"type":"remove","id":"notice"}),
            ],
        ] {
            let (mut peer, _) = listener.accept().unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            peer.set_write_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = BufReader::new(peer.try_clone().unwrap());
            let mut line = String::new();
            loop {
                line.clear();
                assert_ne!(request.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
            }
            let mut body = String::new();
            for frame in frames {
                writeln!(body, "{frame}").unwrap();
            }
            write!(peer, "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        }
    });
    let mut seen = Vec::new();
    let mut handle = |signal| {
        match signal {
            NotifySignal::Snapshot(items) => {
                if seen.is_empty() {
                    assert_eq!(items, Vec::new());
                } else {
                    assert_eq!(items.len(), 1);
                    assert_eq!(items[0].id, "notice");
                }
                seen.push("snapshot");
            }
            NotifySignal::Upsert(item) => {
                assert_eq!(item.id, "notice");
                seen.push("upsert");
            }
            NotifySignal::Lost(_) => seen.push("lost"),
            NotifySignal::Remove(id) => {
                assert_eq!(id, "notice");
                seen.push("remove");
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    };
    if cancellable {
        client
            .follow_notifications_until(&AtomicBool::new(false), &mut handle)
            .unwrap();
    } else {
        client.follow_notifications(&mut handle).unwrap();
    }
    worker.join().unwrap();
    assert_eq!(seen, ["snapshot", "upsert", "lost", "snapshot", "remove"]);
}

#[test]
fn notifications_preserve_delivery_and_reconnect() {
    delivery_and_reconnect(false);
}

#[test]
fn cancellable_notifications_preserve_delivery_and_reconnect() {
    delivery_and_reconnect(true);
}
