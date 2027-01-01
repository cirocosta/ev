use super::*;
use axum::body::Body;
use ev_protocol::{MetaChange, Settings};
use http_body_util::BodyExt as _;

mod compact;
pub(crate) use compact::replay;
mod disconnect;
mod text_recovery;

fn test_app(root: &tempfile::TempDir) -> App {
    let config = crate::Config::new(
        root.path().join("state"),
        root.path().join("home"),
        root.path().into(),
    );
    let (shutdown, _) = tokio::sync::watch::channel(false);
    crate::make_app(
        config,
        "secret".into(),
        shutdown,
        crate::identity::synthetic(),
    )
    .unwrap()
}

fn fixture() -> (tempfile::TempDir, App, std::sync::Arc<ev_session::Session>) {
    let root = tempfile::tempdir().unwrap();
    let app = test_app(&root);
    let settings = Settings {
        provider: "codex".into(),
        model: "gpt-5.5".into(),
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
    std::fs::read(journal_path(root)).unwrap()
}

fn journal_path(root: &tempfile::TempDir) -> std::path::PathBuf {
    root.path()
        .join(format!("state/sessions/{}.jsonl", session_id()))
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

    let response = events(app.clone(), session_id(), 0, EventView::Full)
        .await
        .unwrap();
    let mut body = response.into_body();
    // a second subscriber sees the same frames as the stream's.
    let witness = session.subscribe(2).unwrap();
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
        .flat_map(|frame| line(&*frame.event).unwrap())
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
    let response = events(app.clone(), session_id(), 3, EventView::Full)
        .await
        .unwrap();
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
    let response = events(app.clone(), session_id(), 0, EventView::Full)
        .await
        .unwrap();
    let mut body = response.into_body();
    let journaled = journal(&root);
    let mut received = Vec::new();
    read(&mut body, &mut received, journaled.len() + 1).await;
    let live = journaled.len() + memchr(&received[journaled.len()..]) + 1;
    read(&mut body, &mut received, live).await;
    // the stream reads nothing while these publish, so they wait.
    let witness = session.subscribe(1).unwrap();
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

pub(crate) fn unload(app: &App) {
    let until = std::time::Instant::now() + Duration::from_secs(5);
    while app.sessions.unload_idle(Duration::ZERO).is_empty() {
        assert!(
            std::time::Instant::now() < until,
            "the session stayed loaded"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Wait until `body` ends, failing after 5 s.
async fn ends(body: &mut Body) {
    let until = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match tokio::time::timeout_at(until, body.frame()).await {
            Ok(None | Some(Err(_))) => return,
            Ok(Some(Ok(_))) => {}
            Err(elapsed) => panic!("the stream did not end: {elapsed}"),
        }
    }
}

async fn live_lineage(app: &App, after: u64) -> Value {
    let mut body = events(app.clone(), session_id(), after, EventView::Full)
        .await
        .unwrap()
        .into_body();
    read_live(&mut body).await.1["live"]["lineage"].clone()
}

pub(crate) async fn read_live(body: &mut Body) -> (Vec<Value>, Value) {
    let mut received = Vec::new();
    let mut replay = Vec::new();
    loop {
        let length = received.len() + 1;
        read(body, &mut received, length).await;
        while let Some(end) = received.iter().position(|byte| *byte == b'\n') {
            let frame: Value = serde_json::from_slice(&received[..end]).unwrap();
            if frame["type"] == "live" {
                return (replay, frame);
            }
            replay.push(frame);
            received.drain(..=end);
        }
    }
}

#[tokio::test]
async fn journal_lineage_changes_after_a_same_length_offline_restore() {
    let (root, app, session) = fixture();
    title(&session, "first");
    session.close("first").unwrap();
    drop(session);
    let before = journal(&root);
    let cursor = records(&before).len() as u64;
    let lineage = live_lineage(&app, cursor).await;
    app.sessions.shutdown().unwrap();
    drop(app);

    let restored = String::from_utf8(before.clone())
        .unwrap()
        .replace("title from first", "title from other");
    assert_ne!(restored.as_bytes(), before);
    assert_eq!(restored.len(), before.len());
    assert_eq!(records(restored.as_bytes()).last(), records(&before).last());
    // An independent app has no in-memory state from the original process.
    let restarted = tempfile::tempdir().unwrap();
    let app = test_app(&restarted);
    let path = journal_path(&restarted);
    std::fs::write(&path, before).unwrap();
    std::fs::write(path, restored).unwrap();
    assert_ne!(live_lineage(&app, cursor).await, lineage);
    app.sessions.shutdown().unwrap();
}

/// The response names its replay's lineage before any record, the same as
/// its `live` frame, so a client can tell whether the replay continues the
/// history it holds before it reads one (#1562).
#[tokio::test]
async fn an_events_response_names_its_lineage_before_the_replay() {
    let (root, app, session) = fixture();
    title(&session, "first");
    let cursor = records(&journal(&root)).len() as u64;
    let mut session = Some(session);
    for dormant in [false, true] {
        if dormant {
            drop(session.take());
            unload(&app);
        }
        // Both views, from the start and from a nonzero cursor.
        for view in [EventView::Full, EventView::Compact] {
            for after in [0, cursor - 1] {
                let response = events(app.clone(), session_id(), after, view)
                    .await
                    .unwrap();
                let header = response.headers()["x-ev-lineage"]
                    .to_str()
                    .unwrap()
                    .to_owned();
                assert_ne!(header, "");
                let mut body = response.into_body();
                let (replay, live) = read_live(&mut body).await;
                assert_ne!(
                    replay,
                    Vec::<Value>::new(),
                    "a replay before live from {after}"
                );
                assert_eq!(live["live"]["lineage"], json!(header));
            }
        }
    }
    app.sessions.shutdown().unwrap();
}

/// A successful response never relies on a missing or invalid identity.
#[tokio::test]
async fn an_attachment_without_lineage_cannot_open_an_event_stream() {
    let (_root, app, session) = fixture();
    let mut attached = app.sessions.attach(&session_id(), 0).unwrap();
    let live = match &mut attached {
        ev_session::Attached::Live(subscription) => &mut subscription.live,
        ev_session::Attached::Dormant(dormant) => &mut dormant.live,
    };
    live["live"].as_object_mut().unwrap().remove("lineage");
    assert!(follow(app.clone(), session_id(), attached, EventView::Full).is_err());
    drop(session);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn journal_lineage_survives_appends_and_unload_reload() {
    let (root, app, session) = fixture();
    let lineage = live_lineage(&app, 1).await;
    assert!(lineage.as_str().is_some_and(|id| !id.is_empty()));
    title(&session, "first");
    let cursor = records(&journal(&root)).len() as u64;
    assert_eq!(live_lineage(&app, cursor).await, lineage);
    drop(session);
    unload(&app);
    assert_eq!(live_lineage(&app, cursor).await, lineage);
    assert_eq!(app.sessions.loaded_infos().len(), 0);
    let session = app.sessions.get(&session_id()).unwrap();
    assert_eq!(live_lineage(&app, cursor).await, lineage);
    drop(session);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn journal_lineage_change_ends_an_existing_http_stream() {
    let (root, app, session) = fixture();
    let mut body = events(app.clone(), session_id(), 1, EventView::Full)
        .await
        .unwrap()
        .into_body();
    read(&mut body, &mut Vec::new(), 1).await; // initial live frame
    drop(session);
    unload(&app);
    let (replacement_root, replacement_app, replacement_session) = fixture();
    title(&replacement_session, "replacement");
    drop(replacement_session);
    replacement_app.sessions.shutdown().unwrap();
    let replacement = root.path().join("replacement");
    std::fs::write(&replacement, journal(&replacement_root)).unwrap();
    std::fs::rename(replacement, journal_path(&root)).unwrap();
    // Skip the initial flush marker, but reject any replay or second live frame.
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(frame) = body.frame().await {
            let data = frame.unwrap().into_data().unwrap();
            assert_eq!(data, Bytes::new(), "the stream continued after replacement");
        }
    })
    .await
    .unwrap();
    app.sessions.shutdown().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_follows_an_unloaded_session_across_loads_without_loading_it() {
    let (root, app, session) = fixture();
    let id = session_id();
    drop(session);
    unload(&app);
    let response = events(app.clone(), id.clone(), 0, EventView::Full)
        .await
        .unwrap();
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

#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_dropped_for_a_full_queue_gets_each_record_once() {
    let (root, app, session) = fixture();
    let response = events(app.clone(), session_id(), 0, EventView::Full)
        .await
        .unwrap();
    let mut body = response.into_body();
    let mut received = Vec::new();
    read_records(&mut body, &mut received, records(&journal(&root)).len()).await;
    // the stream reads nothing meanwhile, so its 1024 frame queue fills
    // and the session drops it; the stream attaches again.
    for n in 0..1500 {
        let change = MetaChange {
            title: Some(format!("title {n}")),
            ..MetaChange::default()
        };
        session.set_meta("client", change).unwrap();
    }
    let journaled = records(&journal(&root));
    read_records(&mut body, &mut received, journaled.len()).await;
    assert_eq!(records(&received), journaled);
    drop(body);
    drop(session);
    app.sessions.shutdown().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_viewer_recovers_a_missed_controller_change() {
    let (root, app, session) = fixture();
    session.claim("first").unwrap();
    let before = journal(&root);
    let after = records(&before).len() as u64;
    let attached = app.sessions.attach(&session_id(), after).unwrap();
    for _ in 0..1025 {
        session.claim("first").unwrap();
    }
    let removed = || app.sessions.timing().sessions[0].fanout.removed;
    assert_eq!(removed(), 0, "repeat claims must not retire the viewer");
    session.claim("second").unwrap();

    let mut body = follow(app.clone(), session_id(), attached, EventView::Full)
        .unwrap()
        .into_body();
    let mut controllers = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(frame) = body.frame().await {
            let Ok(data) = frame.unwrap().into_data() else {
                continue;
            };
            for line in data
                .split(|byte| *byte == b'\n')
                .filter(|line| !line.is_empty())
            {
                let frame: Value = serde_json::from_slice(line).unwrap();
                if let Some(controller) = frame["live"]["controller"].as_str() {
                    controllers.push(controller.to_owned());
                }
            }
            if controllers.last().is_some_and(|client| client == "second") {
                break;
            }
        }
    })
    .await
    .expect("live snapshot with the new controller");
    assert_eq!(controllers, ["first", "second"]);
    assert_eq!(journal(&root), before);
    drop(body);
    app.sessions.shutdown().unwrap();
}

/// What a viewer's stream sends when its subscription filled before the
/// stream read any of it: 1024 control frames fill the queue, two more
/// are dropped, and the next record removes it. The bytes run to the
/// end of the attach after that, with the cursor before it, the
/// journaled record it replays, and the stream's body, still open.
async fn slow_viewer(app: &App, root: &tempfile::TempDir) -> (Vec<u8>, u64, Vec<u8>, Body) {
    let session = app.sessions.get(&session_id()).unwrap();
    let after = records(&journal(root)).len() as u64;
    let attached = app.sessions.attach(&session_id(), after).unwrap();
    for _ in 0..1026 {
        session.claim("client").unwrap();
    }
    let change = MetaChange {
        title: Some("after the queue filled".into()),
        ..MetaChange::default()
    };
    session.set_meta("client", change).unwrap();
    let mut journaled = records(&journal(root));
    assert_eq!(journaled.len() as u64, after + 1);
    let mut body = follow(app.clone(), session_id(), attached, EventView::Full)
        .unwrap()
        .into_body();
    let mut received = Vec::new();
    read_records(&mut body, &mut received, 1).await;
    (received, after, journaled.pop().unwrap(), body)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_viewer_is_told_why_before_it_attaches_again() {
    let (root, app, session) = fixture();
    let (received, _, record, body) = slow_viewer(&app, &root).await;
    let raw: Vec<&[u8]> = received.split_inclusive(|byte| *byte == b'\n').collect();
    let lines: Vec<Value> = raw
        .iter()
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect();
    let kinds: Vec<&str> = lines
        .iter()
        .map(|line| line["type"].as_str().unwrap())
        .collect();
    let tail = kinds.last_chunk::<3>();
    assert_eq!(kinds.len(), 1 + 1024 + 1 + 1 + 1, "{tail:?}");
    assert_eq!(kinds[0], "live");
    assert!(kinds[1..=1024].iter().all(|kind| *kind == "control"));
    // the reason comes after the queued frames, before the replay.
    let reason = &lines[1025];
    assert_eq!(reason["type"], "ping");
    assert_eq!(reason["ping"], json!({"reason":"slow","missed":2}));
    assert!(reason["seq"].is_null() && reason["time"].is_string());
    assert_eq!(raw[1026], record);
    assert_eq!(kinds[1027], "live");
    let row = app
        .sessions
        .timing()
        .sessions
        .into_iter()
        .find(|row| row.id == session_id())
        .unwrap();
    assert_eq!(
        row.fanout,
        ev_protocol::timing::Fanout {
            dropped: 2,
            removed: 1,
            reattached: 1,
        }
    );
    // the removed subscription went with its stream's attach again; the
    // new one carries the stream's count of them.
    assert_eq!(row.subscribers.len(), 1);
    assert_eq!(row.subscribers[0].fanout.reattached, 1);
    assert!(row.subscribers[0].passive);
    drop(body);
    drop(session);
    app.sessions.shutdown().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_knows_no_reason_follows_past_it() {
    let (root, app, session) = fixture();
    let (received, after, _, body) = slow_viewer(&app, &root).await;
    drop(body);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        use std::io::{Read as _, Write as _};
        let (mut stream, _) = listener.accept().unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nX-Ev-Lineage: fixture-life\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            received.len()
        )
        .unwrap();
        stream.write_all(&received).unwrap();
    });
    // the typed follow decodes every frame, so it is the strictest client
    // there is.
    let client = ev_client::Client::new(ev_client::Endpoint::Tcp(address.to_string()), "older");
    let signals = tokio::task::spawn_blocking(move || {
        let mut signals = Vec::new();
        client
            .follow(&session_id(), after, |signal| {
                let done = matches!(&signal, ev_client::Signal::Event(event) if event.seq > 0);
                signals.push(signal);
                if done {
                    std::ops::ControlFlow::Break(())
                } else {
                    std::ops::ControlFlow::Continue(())
                }
            })
            .unwrap();
        signals
    })
    .await
    .unwrap();
    server.join().unwrap();
    let [
        ev_client::Signal::Connected,
        ev_client::Signal::Lineage(_),
        frames @ ..,
    ] = &signals[..]
    else {
        panic!("the follow did not connect: {:?}", signals.first());
    };
    assert_eq!(frames.len(), 1 + 1024 + 1 + 1);
    assert!(matches!(frames[1025], ev_client::Signal::KeepAlive));
    assert!(matches!(&frames[1026], ev_client::Signal::Event(event) if event.seq == after + 1));
    drop(session);
    app.sessions.shutdown().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn forwarding_stops_at_a_record_out_of_order() {
    let (_root, app, session) = fixture();
    let subscription = session.subscribe_passive(1).unwrap();
    let published = |seq: u64| ev_session::Published {
        event: std::sync::Arc::new(json!({"seq":seq,"type":"meta"})),
        line: Bytes::from(format!("{{\"seq\":{seq}}}\n")),
    };
    // a gap and a repeat.
    for (first, next) in [(3, 1), (1, 1)] {
        let mut cursor = next;
        let (bytes, in_order) = forward(
            &subscription,
            published(first),
            &mut cursor,
            EventView::Full,
        );
        assert!(bytes.is_empty() && !in_order, "seq {first} after {next}");
        assert_eq!(cursor, next);
    }
    // a gap behind a record in order: the record goes, the gap waits.
    let change = MetaChange {
        title: Some("later".into()),
        ..MetaChange::default()
    };
    session.set_meta("client", change).unwrap();
    let mut cursor = 5;
    let (bytes, in_order) = forward(&subscription, published(6), &mut cursor, EventView::Full);
    assert_eq!(&bytes[..], b"{\"seq\":6}\n");
    assert!(!in_order);
    assert_eq!(cursor, 6);
    drop(subscription);
    drop(session);
    app.sessions.shutdown().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_followed_session_ends_its_streams() {
    for loaded in [false, true] {
        let (_root, app, session) = fixture();
        let id = session_id();
        session.close("client").unwrap();
        drop(session);
        let app = if loaded {
            app
        } else {
            // a restart leaves the closed session unloaded.
            app.sessions.shutdown().unwrap();
            let config = (*app.config).clone();
            drop(app);
            let (shutdown, _) = tokio::sync::watch::channel(false);
            crate::make_app(
                config,
                "secret".into(),
                shutdown,
                crate::identity::synthetic(),
            )
            .unwrap()
        };
        assert_eq!(app.sessions.loaded_infos().len(), usize::from(loaded));
        let response = events(app.clone(), id.clone(), 0, EventView::Full)
            .await
            .unwrap();
        let mut body = response.into_body();
        let mut received = Vec::new();
        read_records(&mut body, &mut received, 2).await;
        let sessions = app.sessions.clone();
        tokio::task::spawn_blocking(move || sessions.delete(&id).unwrap())
            .await
            .unwrap();
        ends(&mut body).await;
        app.sessions.shutdown().unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dormant_stream_ends_at_shutdown_and_leaves_no_watch() {
    let (_root, app, session) = fixture();
    let id = session_id();
    drop(session);
    unload(&app);
    for shutdown in [false, true] {
        let response = events(app.clone(), id.clone(), 0, EventView::Full)
            .await
            .unwrap();
        let mut body = response.into_body();
        let mut received = Vec::new();
        read_records(&mut body, &mut received, 1).await;
        assert_eq!(app.sessions.describe(&id).unwrap()["watchers"], 1);
        if shutdown {
            app.shutdown.send_replace(true);
            ends(&mut body).await;
        } else {
            drop(body);
        }
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while app.sessions.describe(&id).unwrap()["watchers"] != 0 {
            assert!(std::time::Instant::now() < until, "a watch stayed");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    app.sessions.shutdown().unwrap();
}

/// Streams that attach in the same instant, as when their server
/// restarts, do not ping together: the first ping of each is drawn from
/// the second half of the period, and the period stands from then on,
/// so no stream is silent for longer than before.
#[tokio::test(start_paused = true)]
async fn streams_attached_together_ping_apart() {
    let attached = tokio::time::Instant::now();
    let mut heartbeats: Vec<_> = (0..100)
        .map(|seed| heartbeat(&mut Jitter::seeded(seed)))
        .collect();
    // how many first pings fall in each tenth of the half period.
    let mut tenths = [0; 10];
    for heartbeat in &mut heartbeats {
        let first = heartbeat.tick().await;
        let waited = first.duration_since(attached);
        assert!(
            (PING_EVERY / 2..PING_EVERY).contains(&waited),
            "a first ping {waited:?} after its stream attached"
        );
        let tenth = waited.saturating_sub(PING_EVERY / 2).as_millis() * 20 / PING_EVERY.as_millis();
        tenths[usize::try_from(tenth).unwrap()] += 1;
        assert_eq!(heartbeat.tick().await.duration_since(first), PING_EVERY);
    }
    assert!(
        tenths.iter().all(|pings| (1..=25).contains(pings)),
        "first pings of 100 streams by tenth of the window: {tenths:?}"
    );
}

/// A session's stream pings with the heartbeat every stream shares: its
/// first ping comes in the second half of the period after it opens,
/// and the next a period later.
#[tokio::test(start_paused = true)]
async fn heartbeats_carry_the_time_each_is_sent() {
    let (_root, app, session) = fixture();
    drop(session);
    let response = events(app.clone(), session_id(), 0, EventView::Full)
        .await
        .unwrap();
    let opened = tokio::time::Instant::now();
    let mut body = response.into_body();
    let (mut received, mut pings, mut at) = (Vec::new(), Vec::new(), Vec::new());
    while pings.len() < 2 {
        // the paused clock jumps to the next heartbeat.
        let frame = tokio::time::timeout(Duration::from_secs(60), body.frame())
            .await
            .expect("stream frame")
            .unwrap()
            .unwrap();
        let Ok(data) = frame.into_data() else {
            continue;
        };
        received.extend_from_slice(&data);
        while let Some(end) = received.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = received.drain(..=end).collect();
            let frame: Value = serde_json::from_slice(&line).unwrap();
            if frame["type"] == "ping" {
                pings.push(frame["time"].as_str().unwrap().to_owned());
                at.push(tokio::time::Instant::now());
            }
        }
    }
    assert_ne!(pings[0], pings[1]);
    assert!(pings.iter().all(|time| time.ends_with('Z')), "{pings:?}");
    // only the heartbeat moves the paused clock.
    let first = at[0].duration_since(opened);
    assert!((PING_EVERY / 2..PING_EVERY).contains(&first), "{first:?}");
    assert_eq!(at[1].duration_since(at[0]), PING_EVERY);
    app.sessions.shutdown().unwrap();
}

/// `prepared` work that runs until its cancel, then reports through `stopped`.
fn until_cancelled(
    app: &App,
    limit: Duration,
    stopped: tokio::sync::oneshot::Sender<()>,
) -> Response {
    prepared(app.clone(), "working", limit, move |cancel, _| {
        while !cancel.is_cancelled() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = stopped.send(());
        Err(ev_session::SessionError::invalid("cancelled"))
    })
}

#[tokio::test]
async fn prepared_work_stops_when_its_client_leaves() {
    let (_root, app, session) = fixture();
    drop(session);
    let (stopped, seen) = tokio::sync::oneshot::channel();
    let mut body = until_cancelled(&app, Duration::from_secs(60), stopped).into_body();
    read(&mut body, &mut Vec::new(), 1).await;
    drop(body);
    tokio::time::timeout(Duration::from_secs(5), seen)
        .await
        .expect("the work saw its cancel")
        .unwrap();
}

#[tokio::test]
async fn prepared_work_out_of_time_stops_before_its_error() {
    let (_root, app, session) = fixture();
    drop(session);
    let (stopped, mut seen) = tokio::sync::oneshot::channel();
    let body = until_cancelled(&app, Duration::from_millis(50), stopped).into_body();
    let bytes = tokio::time::timeout(Duration::from_secs(5), body.collect())
        .await
        .expect("the stream ends")
        .unwrap()
        .to_bytes();
    let last = bytes.trim_ascii_end().rsplit(|byte| *byte == b'\n').next();
    let last: Value = serde_json::from_slice(last.unwrap()).unwrap();
    assert_eq!(
        last["message"], "the work timed out; retry the same request",
        "{last}"
    );
    assert!(seen.try_recv().is_ok());
}

#[tokio::test]
async fn prepared_work_keeps_success_after_deadline() {
    let (_root, app, session) = fixture();
    drop(session);
    let body = prepared(app, "working", Duration::from_millis(50), |cancel, _| {
        while !cancel.is_cancelled() {
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok::<_, ev_session::SessionError>(json!("ready after cancellation"))
    })
    .into_body();
    let bytes = tokio::time::timeout(Duration::from_secs(5), body.collect())
        .await
        .expect("the stream ends")
        .unwrap()
        .to_bytes();
    let frames: Vec<Value> = std::str::from_utf8(&bytes)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let terminal: Vec<_> = frames
        .iter()
        .filter(|frame| matches!(frame["type"].as_str(), Some("result" | "error")))
        .collect();
    assert_eq!(
        terminal,
        [&json!({"type":"result","result":"ready after cancellation"})]
    );
    assert_eq!(frames.last(), Some(terminal[0]));
}

#[test]
fn replay_pieces_make_the_chunks_of_their_concatenation() {
    let live = b"{\"type\":\"live\"}\n".to_vec();
    for total in [0usize, 1, 65_535, 65_536, 65_537, 131_072, 131_073, 200_000] {
        let bytes: Vec<u8> = (0..total)
            .map(|i| u8::try_from((i * 7 + i / 256) % 251).unwrap())
            .collect();
        // the joined replay as one buffer: 64 KiB while more remains, then the rest and live.
        let mut expected = Vec::new();
        let mut rest = &bytes[..];
        while rest.len() > 64 << 10 {
            expected.push(rest[..64 << 10].to_vec());
            rest = &rest[64 << 10..];
        }
        expected.push([rest, &live].concat());
        let split = |sizes: &[usize]| {
            let mut rest = Bytes::from(bytes.clone());
            let mut pieces = Vec::new();
            for size in sizes.iter().cycle() {
                if rest.is_empty() {
                    break;
                }
                pieces.push(rest.split_to((*size).min(rest.len())));
            }
            pieces
        };
        for pieces in [
            vec![Bytes::from(bytes.clone())],
            split(&[100]),
            split(&[70000, 10, usize::MAX]),
        ] {
            let chunks: Vec<Vec<u8>> = ReplayChunks::new(pieces, live.clone())
                .map(|chunk| chunk.to_vec())
                .collect();
            assert_eq!(chunks, expected, "total {total}");
        }
    }
}
