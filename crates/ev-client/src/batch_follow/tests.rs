use super::*;
use crate::scripted::{ok, refused, serve};

const SESSION: &str = r#"{"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{"id":"0123456789abcdef0123456789abcdef","cwd":"/w","settings":{"model":"m","permissions":"ask"}}}"#;
const INPUT: &str = r#"{"seq":2,"time":"2026-10-18T10:00:00Z","type":"input","input":{"id":"i1","text":"first","mode":"queue"}}"#;
const MESSAGE: &str = r#"{"seq":3,"time":"2026-10-18T10:00:00Z","type":"message","message":{"role":"user","text":"first","input":"i1"}}"#;
const LIVE: &str = r#"{"time":"2026-10-18T10:00:00Z","type":"live"}"#;
const CLOSE: &str = r#"{"seq":4,"time":"2026-10-18T10:00:00Z","type":"close"}"#;
const BAD: &str = r#"{"seq":3,"time":"2026-10-18T10:00:00Z","type":"turn.start","turn_start":7}"#;

#[tokio::test]
async fn small_prefixes_reuse_the_buffer_and_keep_the_partial_tail() {
    let line = format!("{LIVE}\n");
    let mut pending = Vec::new();
    for _ in 0..256 {
        pending.extend_from_slice(line.as_bytes());
        let capacity = pending.capacity();
        assert_eq!(
            decode_prefix(&mut pending, line.len()).await.unwrap().len(),
            1
        );
        assert_eq!(pending, [] as [u8; 0]);
        assert_eq!(pending.capacity(), capacity);
    }

    let split = line.len() / 2;
    pending.extend_from_slice(line.as_bytes());
    pending.extend_from_slice(&line.as_bytes()[..split]);
    decode_prefix(&mut pending, line.len()).await.unwrap();
    assert_eq!(pending, &line.as_bytes()[..split]);
    pending.extend_from_slice(&line.as_bytes()[split..]);
    let decoded = decode_prefix(&mut pending, line.len()).await.unwrap();
    let mut signals = Vec::new();
    deliver_block(decoded, &mut 0, &mut true, &mut signals, &mut false).unwrap();
    assert!(matches!(signals.as_slice(), [Signal::Event(event)] if event.kind == TYPE_LIVE));
    assert_eq!(pending, [] as [u8; 0]);
}

fn named(body: &str, lineage: &str) -> String {
    ok(body).replacen(
        "Content-Type:",
        &format!("X-Ev-Lineage: {lineage}\r\nContent-Type:"),
        1,
    )
}

#[tokio::test]
async fn replaced_lineage_resets_before_connected_or_replay() {
    let first = format!("{SESSION}\n{INPUT}\n");
    let replacement = format!("{SESSION}\n{INPUT}\n{MESSAGE}\n{CLOSE}\n");
    let (transport, mut seen, server) = serve(vec![
        named(&first, "old"),
        named(&replacement, "new"),
        named(&replacement, "new"),
    ])
    .await;
    let (batches, result) = run(&transport, 0).await;
    result.unwrap();
    assert_eq!(
        shown(&batches),
        [
            "Connected",
            "Lineage(\"old\")",
            "1:session",
            "2:input",
            "Lost",
            "Reset",
            "Connected",
            "Lineage(\"new\")",
            "1:session",
            "2:input",
            "3:message",
            "4:close"
        ]
    );
    for after in [0, 2, 0] {
        assert!(
            seen.recv()
                .await
                .unwrap()
                .head
                .starts_with(&format!("GET /v1/sessions/s1/events?after={after} "))
        );
    }
    server.await.unwrap();
}

async fn run(transport: &Transport, after: u64) -> (Vec<Vec<Signal>>, Result<(), Error>) {
    let mut batches = Vec::new();
    let result = transport
        .follow_batches_resuming(
            "s1",
            &mut FollowCursor::new(after),
            CancellationToken::new(),
            |batch| {
                batches.push(batch);
                std::future::ready(ControlFlow::Continue(()))
            },
        )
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
    let (transport, mut seen, server) =
        serve(vec![named(&first, "same"), named(&second, "same")]).await;
    let (batches, result) = run(&transport, 0).await;
    result.unwrap();
    assert_eq!(
        shown(&batches),
        [
            "Connected",
            "Lineage(\"same\")",
            "1:session",
            "2:input",
            "Lost",
            "Connected",
            "Lineage(\"same\")",
            "3:message",
            "0:live",
            "4:close",
        ]
    );
    // one callback for the whole read, not one for each frame.
    assert_eq!(batches[1].len(), 2);
    server.await.unwrap();
    for after in [0, 2] {
        let head = seen.recv().await.unwrap().head;
        assert_eq!(
            head.lines().next().unwrap(),
            format!("GET /v1/sessions/s1/events?after={after} HTTP/1.1")
        );
    }
}

#[tokio::test]
async fn a_refused_cursor_resets_and_restarts_from_zero() {
    let body = format!("{SESSION}\n{INPUT}\n{MESSAGE}\n{CLOSE}\n");
    let (transport, mut seen, server) = serve(vec![
        refused("409 Conflict", r#"{"error":"no","code":"cursor"}"#),
        named(&body, "same"),
    ])
    .await;
    let (batches, result) = run(&transport, 9).await;
    result.unwrap();
    assert_eq!(
        shown(&batches),
        [
            "Reset",
            "Connected",
            "Lineage(\"same\")",
            "1:session",
            "2:input",
            "3:message",
            "4:close"
        ]
    );
    server.await.unwrap();
    for after in [9, 0] {
        let head = seen.recv().await.unwrap().head;
        assert_eq!(
            head.lines().next().unwrap(),
            format!("GET /v1/sessions/s1/events?after={after} HTTP/1.1")
        );
    }
}

#[tokio::test]
async fn an_unknown_session_ends_the_follow_with_the_refusal() {
    let (transport, _seen, server) = serve(vec![refused(
        "404 Not Found",
        r#"{"error":"no","code":"not_found"}"#,
    )])
    .await;
    let (batches, result) = run(&transport, 0).await;
    assert_eq!(shown(&batches), Vec::<String>::new());
    assert_eq!(result.unwrap_err().code(), Some("not_found"));
    server.await.unwrap();
}

#[tokio::test]
async fn an_unreadable_event_is_reported_and_passed() {
    let body = format!("{SESSION}\n{INPUT}\n{BAD}\n{CLOSE}\n");
    let (transport, _seen, server) = serve(vec![named(&body, "same")]).await;
    let (batches, result) = run(&transport, 0).await;
    result.unwrap();
    assert_eq!(
        shown(&batches),
        [
            "Connected",
            "Lineage(\"same\")",
            "1:session",
            "2:input",
            "Unreadable(3)",
            "4:close"
        ]
    );
    server.await.unwrap();
}

#[tokio::test]
async fn the_live_frame_after_a_replays_close_is_delivered_before_the_end() {
    // the real server ends a replay with the `live` frame, after the close.
    let first = format!("{SESSION}\n{INPUT}\n{MESSAGE}\n{CLOSE}\n");
    let (transport, _seen, server) = serve(vec![named(&format!("{first}{LIVE}\n"), "same")]).await;
    let (batches, result) = run(&transport, 0).await;
    result.unwrap();
    assert_eq!(
        shown(&batches),
        [
            "Connected",
            "Lineage(\"same\")",
            "1:session",
            "2:input",
            "3:message",
            "4:close",
            "0:live"
        ]
    );
    server.await.unwrap();
}

#[tokio::test]
async fn complete_corrupt_records_end_batch_follow() {
    for body in [
        "not json\n",
        "{\"seq\":2,\"time\":\"2026-10-18T10:00:00Z\",\"type\":\"message\"}\n",
    ] {
        let (transport, _seen, server) = serve(vec![named(body, "same")]).await;
        let mut lost = false;
        let result = transport
            .follow_batches_resuming(
                "s1",
                &mut FollowCursor::new(0),
                CancellationToken::new(),
                |batch| {
                    if batch.iter().any(|signal| matches!(signal, Signal::Lost(_))) {
                        lost = true;
                        std::future::ready(ControlFlow::Break(()))
                    } else {
                        std::future::ready(ControlFlow::Continue(()))
                    }
                },
            )
            .await;
        server.await.unwrap();
        assert!(
            matches!(result, Err(Error::Decode(_))),
            "{body:?}: {result:?}"
        );
        assert!(!lost);
    }
}

#[tokio::test]
async fn retained_cursor_checks_lineage_after_terminal_error() {
    let old = format!("{SESSION}\nnot json\n");
    let replacement = format!("{SESSION}\n{INPUT}\n{MESSAGE}\n{CLOSE}\n");
    let (transport, mut seen, server) = serve(vec![
        named(&old, "old"),
        named(&replacement, "new"),
        named(&replacement, "new"),
    ])
    .await;
    let mut cursor = FollowCursor::new(0);
    let mut batches = Vec::new();
    let first = transport
        .follow_batches_resuming("s1", &mut cursor, CancellationToken::new(), |batch| {
            batches.push(batch);
            std::future::ready(ControlFlow::Continue(()))
        })
        .await;
    assert!(matches!(first, Err(Error::Decode(_))));
    transport
        .follow_batches_resuming("s1", &mut cursor, CancellationToken::new(), |batch| {
            batches.push(batch);
            std::future::ready(ControlFlow::Continue(()))
        })
        .await
        .unwrap();
    assert_eq!(
        shown(&batches),
        [
            "Connected",
            "Lineage(\"old\")",
            "1:session",
            "Reset",
            "Connected",
            "Lineage(\"new\")",
            "1:session",
            "2:input",
            "3:message",
            "4:close"
        ]
    );
    for after in [0, 1, 0] {
        assert!(
            seen.recv()
                .await
                .unwrap()
                .head
                .contains(&format!("after={after} "))
        );
    }
    server.await.unwrap();
}

#[tokio::test]
async fn cancelled_delivery_does_not_advance_retained_cursor() {
    let first = format!("{SESSION}\n");
    let rest = format!("{SESSION}\n{INPUT}\n{MESSAGE}\n{CLOSE}\n");
    let (transport, mut seen, server) =
        serve(vec![named(&first, "same"), named(&rest, "same")]).await;
    let mut cursor = FollowCursor::new(0);
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    transport
        .follow_batches_resuming("s1", &mut cursor, cancel, |batch| {
            let pending = batch
                .iter()
                .any(|signal| matches!(signal, Signal::Event(_)));
            let token = token.clone();
            async move {
                if pending {
                    token.cancel();
                    std::future::pending::<()>().await;
                }
                ControlFlow::Continue(())
            }
        })
        .await
        .unwrap();
    let mut batches = Vec::new();
    transport
        .follow_batches_resuming("s1", &mut cursor, CancellationToken::new(), |batch| {
            batches.push(batch);
            std::future::ready(ControlFlow::Continue(()))
        })
        .await
        .unwrap();
    assert_eq!(
        shown(&batches),
        [
            "Connected",
            "Lineage(\"same\")",
            "1:session",
            "2:input",
            "3:message",
            "4:close"
        ]
    );
    for _ in 0..2 {
        assert!(seen.recv().await.unwrap().head.contains("after=0 "));
    }
    server.await.unwrap();
}

#[tokio::test]
async fn an_unnamed_answer_is_refused_before_batch_delivery() {
    let (transport, _seen, server) = serve(vec![ok(&format!("{SESSION}\n"))]).await;
    let (batches, result) = run(&transport, 0).await;
    assert!(matches!(result, Err(Error::Invalid(_))));
    assert_eq!(batches, [] as [Vec<Signal>; 0]);
    server.await.unwrap();
}

/// One ready chunk per read: the intervening Pending stops the eager gather.
fn partitioned(parts: Vec<Vec<u8>>) -> reqwest::Response {
    use std::task::Poll;
    let mut parts = parts.into_iter();
    let mut pause = false;
    let stream = futures_util::stream::poll_fn(move |cx| {
        if std::mem::take(&mut pause) {
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        pause = true;
        Poll::Ready(parts.next().map(Ok::<_, std::io::Error>))
    });
    tokio_tungstenite::tungstenite::http::Response::new(reqwest::Body::wrap_stream(stream)).into()
}

#[tokio::test]
async fn fragments_keep_the_tail_across_small_and_large_cuts() {
    for padding in [0, PARALLEL_BYTES] {
        let mut old = SESSION.as_bytes().to_vec();
        old.resize(old.len() + padding, b' ');
        let input = INPUT.replace("first", "café");
        let split = input.find('é').unwrap() + 1;
        // No LF twice, then LF at index zero of the new chunk. The cut
        // retains half a UTF-8 code point in the unfinished second line.
        let mut cut = vec![b'\n'];
        cut.extend_from_slice(&input.as_bytes()[..split]);
        let mut rest = input.as_bytes()[split..].to_vec();
        rest.extend_from_slice(format!("\n{MESSAGE}\n").as_bytes());
        let response = partitioned(vec![old, vec![], cut, rest, b"{bad}\n".to_vec()]);
        let mut batches = Vec::new();
        let mut after = 0;
        let result = read_stream(response, &mut after, &mut |batch| {
            batches.push(batch);
            std::future::ready(ControlFlow::Continue(()))
        })
        .await;
        assert!(matches!(result, Err(Error::Decode(_))));
        assert_eq!(after, 3);
        assert_eq!(shown(&batches), ["1:session", "2:input", "3:message"]);
        assert_eq!(batches.iter().map(Vec::len).collect::<Vec<_>>(), [1, 2]);
        assert!(
            matches!(&batches[1][0], Signal::Event(e) if e.input.as_ref().unwrap().text == "café")
        );
    }
}

#[tokio::test]
async fn unfinished_line_limit_counts_the_old_tail() {
    let response = partitioned(vec![vec![b' '; crate::MAX_EVENT_LINE], vec![b'x']]);
    let mut after = 0;
    let result = read_stream(response, &mut after, &mut |_| async {
        panic!("unexpected batch")
    })
    .await;
    assert!(
        matches!(result, Err(Error::Decode(s)) if s == "remote event exceeds the maximum frame size")
    );
    assert_eq!(after, 0);
}
