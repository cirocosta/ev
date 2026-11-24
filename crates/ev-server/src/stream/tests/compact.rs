use super::*;
use axum::http::{Request, StatusCode};
use tower::ServiceExt as _;

fn records(bytes: &[u8]) -> impl Iterator<Item = Value> + '_ {
    bytes
        .split_inclusive(|&b| b == b'\n')
        .map(|line| serde_json::from_slice(line).unwrap())
}

pub(crate) async fn replay(app: &App, id: &str, query: &str) -> Vec<u8> {
    let mut request = Request::builder()
        .uri(format!("/v1/sessions/{id}/events{query}"))
        .header("X-Ev-Client", "compact-test");
    if !app.trusted {
        request = request.header("Authorization", app.bearer.as_ref());
    }
    let request = request.body(Body::empty()).unwrap();
    let response = crate::router(app.clone()).oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    let mut output = Vec::new();
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(5), body.frame())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        output.extend_from_slice(&frame.into_data().unwrap());
        // the replay and initial live frame can share an HTTP chunk.
        if let Some(start) = output.split_inclusive(|&b| b == b'\n').next_back()
            && serde_json::from_slice::<Value>(start).is_ok_and(|value| value["type"] == "live")
        {
            output.truncate(output.len() - start.len());
            return output;
        }
    }
}

#[tokio::test]
async fn compact_replay_preserves_journal_order_and_default_bytes() {
    let root = tempfile::tempdir().unwrap();
    let app = test_app(&root);
    let fixture = include_bytes!("../../../../ev-protocol/tests/fixtures/multiturn.jsonl");
    let session = records(fixture).next().unwrap();
    let id = session["session"]["id"].as_str().unwrap();
    let journals = app.config.state_dir.join("sessions");
    std::fs::create_dir_all(&journals).unwrap();
    std::fs::write(journals.join(format!("{id}.jsonl")), fixture).unwrap();

    let full = replay(&app, id, "").await;
    let compact = replay(&app, id, "?view=compact").await;
    assert_eq!(full, fixture);
    let mut edits = 0;
    let mut replays = 0;
    let mut expected: Vec<_> = records(&full).collect();
    for event in &mut expected {
        if let Some(message) = event.get_mut("message").and_then(Value::as_object_mut) {
            replays += usize::from(message.remove("replay").is_some());
            if let Some(edit) = message
                .get_mut("facts")
                .and_then(|facts| facts.get_mut("edit"))
            {
                *edit = json!({"path":edit["path"]});
                edits += 1;
            }
        }
    }
    assert!(edits > 0 && replays > 0);
    assert_eq!(records(&compact).collect::<Vec<_>>(), expected);
    assert!(compact.len() < full.len());
    println!(
        "multiturn.jsonl: {} records, {} -> {} bytes",
        expected.len(),
        full.len(),
        compact.len()
    );

    let after = replay(&app, id, "?after=18&view=compact").await;
    assert_eq!(records(&after).collect::<Vec<_>>(), expected[18..]);
    assert_eq!(app.sessions.loaded_infos(), [] as [Value; 0]);
    let loaded = app.sessions.get(id).unwrap();
    assert_eq!(replay(&app, id, "").await, full);
    assert_eq!(replay(&app, id, "?view=compact").await, compact);
    drop(loaded);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn compact_live_keeps_path_and_proposal_without_advancing_past_a_gap() {
    let (_root, app, session) = fixture();
    let subscription = session.subscribe_passive(1).unwrap();
    let event = json!({"type":"message","seq":2,"message":{"replay":{"items":[1]},"facts":{
        "edit":{"path":"note", "before":"old", "after":"new", "added":1}, "proposal":{"version":4}
    }}});
    let first = ev_session::Published {
        line: Bytes::from(line(&event).unwrap()),
        event: std::sync::Arc::new(event.clone()),
    };
    title(&session, "later"); // queues a transient control frame, then a record with seq 2
    let mut cursor = 1;
    let (compact, in_order) = forward(
        &subscription,
        first.clone(),
        &mut cursor,
        EventView::Compact,
    );
    let mut sent = records(&compact);
    assert_eq!(
        sent.next().unwrap(),
        json!({"type":"message","seq":2,"message":{"facts":{
            "edit":{"path":"note"}, "proposal":{"version":4}
        }}})
    );
    assert_eq!(sent.next().unwrap()["type"], "control");
    assert!(sent.next().is_none());
    assert!(!in_order);
    assert_eq!(cursor, 2);

    let mut cursor = 1;
    let (full, in_order) = forward(&subscription, first.clone(), &mut cursor, EventView::Full);
    assert_eq!(full, first.line);
    assert!(in_order);
    assert_eq!(cursor, 2);
    drop(subscription);
    app.sessions.shutdown().unwrap();
}
