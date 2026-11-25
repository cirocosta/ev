//! The async notification calls against a scripted server: the paths,
//! the bodies and the errors are those of the blocking calls.

use std::ops::ControlFlow;

use super::{Act, NotifySignal};
use crate::scripted::{ok, refused, serve};

fn notification(id: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id, "kind": "approval", "level": "important", "title": "Approval needed",
        "created": "2026-10-24T00:00:00Z", "updated": "2026-10-24T00:00:00Z",
    })
}

#[tokio::test]
async fn the_stream_delivers_a_snapshot_then_each_change_and_ends_when_the_handler_says() {
    let frames = [
        serde_json::json!({"type": "snapshot", "notifications": [notification("a")]}),
        serde_json::json!({"type": "ping"}),
        serde_json::json!({"type": "future", "x": 1}),
        serde_json::json!({"type": "upsert", "notification": notification("b")}),
        serde_json::json!({"type": "remove", "id": "a"}),
        serde_json::json!({"type": "upsert", "notification": notification("never")}),
    ];
    let body = frames.iter().fold(String::new(), |mut all, f| {
        all.push_str(&f.to_string());
        all.push('\n');
        all
    });
    let (transport, mut seen, server) = serve(vec![ok(&body)]).await;
    let mut got = Vec::new();
    transport
        .follow_notifications(|signal| {
            let done = matches!(signal, NotifySignal::Remove(_));
            got.push(signal);
            if done {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })
        .await
        .unwrap();
    let request = seen.recv().await.unwrap();
    assert!(
        request
            .head
            .starts_with("GET /v1/notifications/events HTTP/1.1")
    );
    assert!(
        request
            .head
            .to_ascii_lowercase()
            .contains("x-ev-client: test")
    );
    // pings and frames of an unknown kind are not delivered
    let shape: Vec<String> = got
        .iter()
        .map(|s| match s {
            NotifySignal::Snapshot(all) => format!("snapshot {}", all.len()),
            NotifySignal::Upsert(n) => format!("upsert {}", n.id),
            NotifySignal::Remove(id) => format!("remove {id}"),
            NotifySignal::Lost(why) => format!("lost {why}"),
        })
        .collect();
    assert_eq!(shape, ["snapshot 1", "upsert b", "remove a"]);
    server.await.unwrap();
}

#[tokio::test]
async fn a_stream_that_ends_is_an_error_and_a_refusal_carries_the_servers_words() {
    let (transport, _seen, server) = serve(vec![
        ok("{\"type\":\"snapshot\",\"notifications\":[]}\n"),
        refused(
            "404 Not Found",
            r#"{"code":"not_found","error":"no notifications"}"#,
        ),
    ])
    .await;
    let mut got = 0;
    let ended = transport
        .follow_notifications(|_| {
            got += 1;
            ControlFlow::Continue(())
        })
        .await
        .unwrap_err();
    assert_eq!(got, 1);
    assert!(ended.to_string().contains("ended"), "{ended}");
    let error = transport
        .follow_notifications(|_| ControlFlow::Continue(()))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Some("not_found"));
    server.await.unwrap();
}

#[tokio::test]
async fn reading_posts_the_ids_or_all_as_the_blocking_call_does() {
    let (transport, mut seen, server) = serve(vec![
        ok("{}"),
        ok("{}"),
        ok(""),
        "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".into(),
    ])
    .await;
    transport
        .read_notifications(&["a".into(), "session/b".into()], false)
        .await
        .unwrap();
    let first = seen.recv().await.unwrap();
    assert!(
        first
            .head
            .starts_with("POST /v1/notifications/read HTTP/1.1")
    );
    assert_eq!(first.body, r#"{"ids":["a","session/b"]}"#);
    transport.read_notifications(&[], true).await.unwrap();
    assert_eq!(seen.recv().await.unwrap().body, r#"{"all":true}"#);
    // an empty answer is success too
    transport
        .read_notifications(&["c".into()], false)
        .await
        .unwrap();
    assert_eq!(seen.recv().await.unwrap().body, r#"{"ids":["c"]}"#);
    let error = transport.read_notifications(&[], true).await.unwrap_err();
    assert!(matches!(error, crate::Error::Refused { status: 204, .. }));
    server.await.unwrap();
}

#[tokio::test]
async fn acting_posts_to_the_notifications_route_and_reports_a_refusal() {
    let (transport, mut seen, server) = serve(vec![
        ok("{}"),
        refused(
            "409 Conflict",
            r#"{"code":"not_controller","error":"another client controls the session"}"#,
        ),
    ])
    .await;
    let act = Act {
        id: "session/abc".into(),
        state: "approval:1".into(),
        action: "approve".into(),
        key: "key-1".into(),
        claim: false,
    };
    transport.act(&act).await.unwrap();
    let first = seen.recv().await.unwrap();
    assert!(
        first
            .head
            .starts_with("POST /v1/notifications/session%2Fabc/act HTTP/1.1"),
        "{}",
        first.head
    );
    assert_eq!(
        first.body,
        r#"{"state":"approval:1","action":"approve","key":"key-1"}"#
    );
    let claim = Act { claim: true, ..act };
    let error = transport.act(&claim).await.unwrap_err();
    assert_eq!(error.code(), Some("not_controller"));
    assert!(
        seen.recv()
            .await
            .unwrap()
            .body
            .ends_with(r#""claim":true}"#)
    );
    server.await.unwrap();
}

#[tokio::test]
async fn the_stream_decodes_whole_lines_however_the_reads_split_them() {
    let snapshot = serde_json::json!({"type": "snapshot", "notifications": [notification("a")]});
    let snapshot = format!("{snapshot}\n");
    let (head, tail) = snapshot.split_at(snapshot.len() / 2);
    let upsert = |id| {
        format!(
            "{}\n",
            serde_json::json!({"type": "upsert", "notification": notification(id)})
        )
    };
    let several = format!("{}\r\n{}", upsert("b"), upsert("c"));
    let partial = upsert("d");
    let parts = [
        // the snapshot over two reads
        head,
        tail,
        // several lines, one blank, in one read
        &several,
        // a partial line the stream ends on
        &partial[..partial.len() - 1],
    ];
    let (transport, _seen, server) = serve(vec![crate::scripted::chunked(&parts)]).await;
    let mut got = Vec::new();
    let ended = transport
        .follow_notifications(|signal| {
            got.push(match signal {
                NotifySignal::Snapshot(all) => format!("snapshot {}", all[0].id),
                NotifySignal::Upsert(n) => format!("upsert {}", n.id),
                other => format!("{other:?}"),
            });
            ControlFlow::Continue(())
        })
        .await
        .unwrap_err();
    assert_eq!(got, ["snapshot a", "upsert b", "upsert c"]);
    assert!(ended.to_string().contains("ended"), "{ended}");
    server.await.unwrap();
}

#[tokio::test]
async fn a_frame_that_is_not_json_or_a_line_over_the_cap_fails_the_stream() {
    let snapshot = format!(
        "{}\n",
        serde_json::json!({"type": "snapshot", "notifications": [notification("a")]})
    );
    let (transport, _seen, server) =
        serve(vec![crate::scripted::chunked(&[&snapshot, "not json\n"])]).await;
    let mut got = 0;
    let error = transport
        .follow_notifications(|_| {
            got += 1;
            ControlFlow::Continue(())
        })
        .await
        .unwrap_err();
    assert!(matches!(error, crate::Error::Decode(_)), "{error}");
    assert_eq!(got, 1);
    server.await.unwrap();

    // 16 MiB and one byte with no newline, in 1 MiB chunks.
    let piece = "x".repeat(1 << 20);
    let mut parts = vec![piece.as_str(); 16];
    parts.push("x");
    let (transport, _seen, server) = serve(vec![crate::scripted::chunked(&parts)]).await;
    let error = transport
        .follow_notifications(|_| ControlFlow::Continue(()))
        .await
        .unwrap_err();
    assert!(
        matches!(&error, crate::Error::Decode(m) if m == "notification line too large"),
        "{error}"
    );
    // the client hangs up mid-body, which the server may see as an error.
    server.abort();
}
