use super::*;
use axum::body::Body;
use ev_protocol::{MetaChange, Settings};
use http_body_util::BodyExt as _;

fn fixture() -> (tempfile::TempDir, App, std::sync::Arc<ev_session::Session>) {
    let root = tempfile::tempdir().unwrap();
    let config = crate::Config::new(
        root.path().join("state"),
        root.path().join("home"),
        root.path().into(),
    );
    let (shutdown, _) = tokio::sync::watch::channel(false);
    let app = crate::make_app(config, "secret".into(), shutdown).unwrap();
    let settings = Settings {
        provider: "codex".into(),
        model: "gpt-5.5".into(),
        permissions: "full-access".into(),
        ..Settings::default()
    };
    let session = app
        .sessions
        .create(
            "0123456789abcdef0123456789abcdef",
            root.path().to_str().unwrap(),
            Vec::new(),
            settings,
            None,
        )
        .unwrap();
    (root, app, session)
}

fn journal(root: &tempfile::TempDir) -> Vec<u8> {
    std::fs::read(
        root.path()
            .join("state/sessions/0123456789abcdef0123456789abcdef.jsonl"),
    )
    .unwrap()
}

/// Read `body` until it holds at least `length` bytes.
async fn read(body: &mut Body, received: &mut Vec<u8>, length: usize) {
    while received.len() < length {
        let frame = tokio::time::timeout(Duration::from_secs(5), body.frame())
            .await
            .expect("stream frame")
            .unwrap()
            .unwrap();
        if let Ok(data) = frame.into_data() {
            received.extend_from_slice(&data);
        }
    }
}

/// Split the first line, with its newline, off `bytes`.
fn first_line(bytes: &[u8]) -> (&[u8], &[u8]) {
    bytes.split_at(memchr(bytes) + 1)
}
fn memchr(bytes: &[u8]) -> usize {
    bytes.iter().position(|byte| *byte == b'\n').unwrap()
}

fn title(session: &ev_session::Session, client: &str) {
    session.claim(client).unwrap();
    let change = MetaChange {
        title: Some(format!("title from {client} with \"quotes\" and caf\u{e9}")),
        ..MetaChange::default()
    };
    session.set_meta(client, change).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn streamed_bytes_match_per_subscriber_encoding_across_replay_and_reconnect() {
    let (root, app, session) = fixture();
    title(&session, "first");
    let journaled = journal(&root);

    let response = events(app.clone(), session_id(), 0, None).await.unwrap();
    let mut body = response.into_body();
    // a second subscriber sees the same frames as the stream's.
    let witness = session.subscribe(2, "").unwrap();
    // durable records and live control frames, interleaved.
    title(&session, "second");
    title(&session, "third");
    let published: Vec<_> = witness.receiver.try_iter().collect();
    assert_eq!(published.len(), 4);
    assert_eq!(
        published
            .iter()
            .filter(|frame| frame["seq"].as_u64().unwrap_or(0) > 0)
            .count(),
        2
    );
    // what each stream task wrote before: its own encoding of the value.
    let encoded: Vec<u8> = published
        .iter()
        .flat_map(|frame| line(&frame.event).unwrap())
        .collect();
    let shared: Vec<u8> = published
        .iter()
        .flat_map(|frame| frame.line.to_vec())
        .collect();
    assert_eq!(shared, encoded);

    let mut received = Vec::new();
    read(&mut body, &mut received, journaled.len() + 1).await;
    let (replay, rest) = received.split_at(journaled.len());
    assert_eq!(replay, journaled);
    let live_length = memchr(rest) + 1;
    let total = journaled.len() + live_length + encoded.len();
    read(&mut body, &mut received, total).await;
    assert_eq!(received.len(), total);
    let (live, after) = first_line(&received[journaled.len()..]);
    let live: Value = serde_json::from_slice(live).unwrap();
    assert_eq!(live["type"], "live");
    assert_eq!(after, encoded);

    // live durable lines are the journal's lines, so a client reconnecting
    // from its last processed record receives the same bytes.
    let durable: Vec<u8> = published
        .iter()
        .filter(|frame| frame["seq"].as_u64().unwrap_or(0) > 0)
        .flat_map(|frame| frame.line.to_vec())
        .collect();
    let now = journal(&root);
    assert_eq!(&now[journaled.len()..], durable);
    let third = published.iter().rfind(|frame| frame["seq"] == 4).unwrap();
    drop(body);
    let response = events(app.clone(), session_id(), 3, None).await.unwrap();
    let mut body = response.into_body();
    let mut resumed = Vec::new();
    read(&mut body, &mut resumed, third.line.len() + 1).await;
    assert_eq!(&resumed[..third.line.len()], &third.line[..]);
    let (live, _) = first_line(&resumed[third.line.len()..]);
    let live: Value = serde_json::from_slice(live).unwrap();
    assert_eq!(live["type"], "live");
    drop(body);
    drop(witness);
    app.sessions.shutdown().unwrap();
}

fn session_id() -> String {
    "0123456789abcdef0123456789abcdef".into()
}

#[tokio::test(flavor = "multi_thread")]
async fn waiting_live_frames_leave_in_fewer_writes() {
    let (root, app, session) = fixture();
    let response = events(app.clone(), session_id(), 0, None).await.unwrap();
    let mut body = response.into_body();
    let journaled = journal(&root);
    let mut received = Vec::new();
    read(&mut body, &mut received, journaled.len() + 1).await;
    let live = journaled.len() + memchr(&received[journaled.len()..]) + 1;
    read(&mut body, &mut received, live).await;
    // the stream reads nothing while these publish, so they wait.
    let witness = session.subscribe(1, "").unwrap();
    for n in 0..100 {
        let change = MetaChange {
            title: Some(format!("title {n}")),
            ..MetaChange::default()
        };
        session.set_meta("client", change).unwrap();
    }
    let lines: Vec<u8> = witness
        .receiver
        .try_iter()
        .flat_map(|frame| frame.line.to_vec())
        .collect();
    let mut writes = 0;
    while received.len() < live + lines.len() {
        let frame = tokio::time::timeout(Duration::from_secs(5), body.frame())
            .await
            .expect("stream frame")
            .unwrap()
            .unwrap();
        if let Ok(data) = frame.into_data() {
            writes += 1;
            received.extend_from_slice(&data);
        }
    }
    assert_eq!(&received[live..], lines);
    assert!(writes < 50, "{writes} writes for 100 frames");
    drop(body);
    drop(witness);
    app.sessions.shutdown().unwrap();
}

/// The durable records in `bytes`, one line each, without live frames.
fn records(bytes: &[u8]) -> Vec<Vec<u8>> {
    bytes
        .split_inclusive(|byte| *byte == b'\n')
        .filter(|line| {
            serde_json::from_slice::<Value>(line).is_ok_and(|v| v["seq"].as_u64().unwrap_or(0) > 0)
        })
        .map(<[u8]>::to_vec)
        .collect()
}

/// Read `body` until it carries `count` records.
async fn read_records(body: &mut Body, received: &mut Vec<u8>, count: usize) {
    while records(received).len() < count {
        let frame = tokio::time::timeout(Duration::from_secs(5), body.frame())
            .await
            .expect("stream frame")
            .unwrap()
            .unwrap();
        if let Ok(data) = frame.into_data() {
            received.extend_from_slice(&data);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_follows_an_unloaded_session_across_loads_without_loading_it() {
    let (root, app, session) = fixture();
    let id = session_id();
    drop(session);
    let unload = |app: &App| {
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while app.sessions.unload_idle(Duration::ZERO).is_empty() {
            assert!(
                std::time::Instant::now() < until,
                "the session stayed loaded"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    unload(&app);
    let response = events(app.clone(), id.clone(), 0, None).await.unwrap();
    let mut body = response.into_body();
    let mut received = Vec::new();
    let count = records(&journal(&root)).len();
    read_records(&mut body, &mut received, count).await;
    // the viewer read the journal; the session stays unloaded.
    assert_eq!(app.sessions.loaded_infos().len(), 0);
    for round in 0..3 {
        let session = app.sessions.get(&id).unwrap();
        title(&session, &format!("round {round}"));
        drop(session);
        let journaled = records(&journal(&root));
        read_records(&mut body, &mut received, journaled.len()).await;
        assert_eq!(records(&received), journaled);
        // the viewer does not keep it loaded.
        unload(&app);
    }
    drop(body);
    app.sessions.shutdown().unwrap();
}
