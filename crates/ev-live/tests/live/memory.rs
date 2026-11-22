//! The memory store's requests, on the wire: the facts a session sees, a
//! machine's or a project's, a person's adds and changes, the history of
//! a fact, and the proposals of consolidation.

use crate::fake_server;

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use ev_live::{
    ClientConfig, ClientSource, Config, FactChange, FactDraft, Hub, MemoryEvent, SessionKey,
    Source, Wakes,
};
use fake_server::FakeServer;
use serde_json::json;

fn rig() -> (FakeServer, Hub) {
    let server = FakeServer::start("local");
    let mut config = ClientConfig::new("test-client").socket(server.path());
    config.list_interval = Duration::from_millis(40);
    config.discover_interval = Duration::from_millis(200);
    let hub = Hub::new(
        Arc::new(ClientSource::new(config)) as Arc<dyn Source>,
        Wakes::new(|| {}),
        Config {
            workers: 2,
            client: "test-client".into(),
            shutdown_grace: Duration::from_millis(500),
            ..Config::default()
        },
    );
    (server, hub)
}

/// Runs `ask` with a `done` that reports on this thread.
fn answer<T: Send + 'static>(ask: impl FnOnce(Box<dyn FnOnce(T) + Send>)) -> T {
    let (tx, rx) = mpsc::channel();
    ask(Box::new(move |answer| {
        let _ = tx.send(answer);
    }));
    rx.recv_timeout(Duration::from_secs(10)).expect("an answer")
}

#[test]
fn the_facts_a_session_sees_come_with_the_stores_sequence() {
    let (server, hub) = rig();
    server.set_route(
        "GET",
        "/v1/memory/facts",
        200,
        json!({"facts": [{"id": "m1", "level": "project", "text": "uses go"}],
            "seq": 9, "epoch": "e1", "machine": "local", "project": "p"}),
    );
    let key = SessionKey::new("local", "s1");
    let list = answer(|done| hub.session_memory(&key, done)).expect("the facts");
    assert_eq!((list.facts.len(), list.seq, &*list.epoch), (1, 9, "e1"));
    let scoped = answer(|done| hub.scope_memory("local", "project", "github.com/a b", done))
        .expect("the project's facts");
    assert_eq!(scoped.facts[0].id, "m1");
    let seen = server.seen_where("GET", "/v1/memory/facts");
    let paths: Vec<_> = seen.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/v1/memory/facts?session=s1&all=1",
            "/v1/memory/facts?level=project&scope=github.com%2Fa%20b"
        ]
    );
    assert!(seen.iter().all(|s| s.client == "test-client"));
    hub.shutdown();
}

#[test]
fn a_person_adds_and_changes_facts() {
    let (server, hub) = rig();
    let fact = json!({"id": "m2", "level": "machine", "text": "new", "pinned": true});
    server.set_route("POST", "/v1/memory/facts", 200, fact.clone());
    server.set_route("PATCH", "/v1/memory/facts/m2", 200, fact.clone());
    server.set_route("POST", "/v1/memory/facts/m2/revert", 200, fact);
    let draft = FactDraft {
        level: "machine".into(),
        text: "new".into(),
        pinned: true,
        ..FactDraft::default()
    };
    let added = answer(|done| hub.add_fact("local", draft, done)).expect("added");
    assert_eq!(added.id, "m2");
    let change = FactChange {
        text: Some("edited".into()),
        forgotten: Some(true),
        session: "s1".into(),
        ..FactChange::default()
    };
    answer(|done| hub.change_fact("local", "m2", change, done)).expect("changed");
    let revert = FactChange {
        revert: Some("2026-10-18T10:00:00Z".parse().unwrap()),
        reason: "undo".into(),
        ..FactChange::default()
    };
    answer(|done| hub.change_fact("local", "m2", revert, done)).expect("reverted");
    let bodies: Vec<_> = server
        .seen()
        .into_iter()
        .filter(|s| s.method != "GET")
        .map(|s| (s.method, s.path, s.body))
        .collect();
    assert_eq!(
        bodies,
        [
            (
                "POST".into(),
                "/v1/memory/facts".into(),
                json!({"level": "machine", "text": "new", "pinned": true})
            ),
            (
                "PATCH".into(),
                "/v1/memory/facts/m2".into(),
                json!({"text": "edited", "forgotten": true, "session": "s1"})
            ),
            (
                "POST".into(),
                "/v1/memory/facts/m2/revert".into(),
                json!({"to": "2026-10-18T10:00:00Z", "reason": "undo"})
            ),
        ]
    );
    hub.shutdown();
}

#[test]
fn history_and_proposals_and_their_decisions() {
    let (server, hub) = rig();
    server.set_route(
        "GET",
        "/v1/memory/facts/m1/history",
        200,
        json!({"versions": [{"id": "m1", "text": "a", "change": "add", "seq": 1},
            {"id": "m1", "text": "b", "change": "update", "seq": 2}]}),
    );
    server.set_route(
        "GET",
        "/v1/memory/proposals",
        200,
        json!({"proposals": [{"id": "p1", "kind": "promote", "fact": "m1", "level": "machine"}]}),
    );
    server.set_route("PUT", "/v1/memory/proposals/p1/decision", 200, json!({}));
    let versions = answer(|done| hub.fact_history("local", "m1", "s1", done)).expect("history");
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[1].change, "update");
    let proposals = answer(|done| hub.proposals("local", done)).expect("proposals");
    assert_eq!((&*proposals[0].id, &*proposals[0].kind), ("p1", "promote"));
    answer(|done| hub.decide_proposal("local", "p1", false, done)).expect("decided");
    let decision = server.seen_where("PUT", "/v1/memory/proposals/p1/decision");
    assert_eq!(decision[0].body, json!({"accept": false}));
    let history = server.seen_where("GET", "/v1/memory/facts/m1/history");
    assert_eq!(history[0].path, "/v1/memory/facts/m1/history?session=s1");
    hub.shutdown();
}

#[test]
fn a_store_that_is_off_and_an_unknown_machine_refuse_with_words() {
    let (server, hub) = rig();
    server.set_route("GET", "/v1/memory/proposals", 404, json!("memory is off"));
    let error = answer(|done| hub.proposals("local", done)).unwrap_err();
    assert!(error.to_string().contains("memory is off"), "{error}");
    let error = answer(|done| hub.proposals("nowhere", done)).unwrap_err();
    assert!(error.to_string().contains("nowhere"), "{error}");
    hub.shutdown();
}

fn version(seq: u64, id: &str) -> serde_json::Value {
    json!({"id": id, "level": "machine", "text": id, "change": "add", "seq": seq})
}

#[test]
fn a_watch_delivers_versions_in_order_and_connects_again_from_the_last_one() {
    let (server, hub) = rig();
    server.push_stream(
        "/v1/memory/watch",
        &[version(4, "a"), json!({"seq": 0}), version(5, "b")],
    );
    server.push_stream("/v1/memory/watch", &[json!({"seq": 0}), version(6, "c")]);
    let (tx, rx) = mpsc::channel();
    let caller = std::thread::current().id();
    let watch = hub.watch_memory("local", 0, move |event| {
        assert_ne!(std::thread::current().id(), caller, "never the caller's");
        let _ = tx.send(event);
    });
    let mut events = Vec::new();
    // until the second connection's version has come.
    while !matches!(events.last(), Some(MemoryEvent::Version(v)) if v.seq == 6) {
        events.push(rx.recv_timeout(Duration::from_secs(10)).expect("an event"));
    }
    let shown: Vec<String> = events
        .iter()
        .map(|event| match event {
            MemoryEvent::Version(v) => format!("v{} {}", v.seq, v.fact.id),
            MemoryEvent::Ready => "ready".into(),
            MemoryEvent::Lost(_) => "lost".into(),
            MemoryEvent::Failed(why) => panic!("unexpected terminal failure: {why}"),
        })
        .collect();
    assert_eq!(
        shown,
        ["v4 a", "ready", "v5 b", "lost", "ready", "v6 c"],
        "ready once per connection, a loss between"
    );
    let asked: Vec<String> = server
        .seen_where("GET", "/v1/memory/watch")
        .into_iter()
        .map(|s| s.path)
        .collect();
    assert_eq!(
        asked[..2],
        ["/v1/memory/watch?after=0", "/v1/memory/watch?after=5"],
        "again from the last sequence delivered"
    );
    // stopping ends it: no event comes after, and no connection is made.
    watch.stop();
    let connections = server.seen_where("GET", "/v1/memory/watch").len();
    std::thread::sleep(Duration::from_millis(1300));
    assert!(
        server.seen_where("GET", "/v1/memory/watch").len() <= connections + 1,
        "no reconnect after stop"
    );
    while let Ok(event) = rx.try_recv() {
        assert!(
            matches!(event, MemoryEvent::Lost(_)),
            "only the end of the connection in flight: {event:?}"
        );
    }
    hub.shutdown();
}

#[test]
fn a_watch_stops_at_the_same_cursor_after_repeated_decode_failures() {
    let (server, hub) = rig();
    for first in [vec![version(1, "a")], vec![], vec![]] {
        let mut frames = first;
        frames.extend([
            json!({"id": "b", "seq": 2, "text": 42}),
            version(3, "c"),
            json!({"type": "ready"}),
        ]);
        server.push_stream("/v1/memory/watch", &frames);
    }
    let (tx, rx) = mpsc::channel();
    let _watch = hub.watch_memory("local", 0, move |event| {
        let _ = tx.send(event);
    });
    let recv = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(recv(), MemoryEvent::Version(v) if v.seq == 1));
    assert!(matches!(recv(), MemoryEvent::Lost(_)));
    assert!(matches!(recv(), MemoryEvent::Lost(_)));
    assert!(
        matches!(recv(), MemoryEvent::Failed(why) if why.contains("unreadable memory watch record"))
    );
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
    let paths: Vec<_> = server
        .seen_where("GET", "/v1/memory/watch")
        .into_iter()
        .map(|s| s.path)
        .collect();
    assert_eq!(
        paths,
        [
            "/v1/memory/watch?after=0",
            "/v1/memory/watch?after=1",
            "/v1/memory/watch?after=1"
        ]
    );
    hub.shutdown();
}

#[test]
fn a_watch_stops_after_persistent_replay_failure_at_the_resumed_cursor() {
    let (server, hub) = rig();
    let failed = [
        json!("memory_replay_failed"),
        version(130, "must-not-skip"),
        json!({"type": "ready"}),
    ];
    let mut first = vec![version(128, "last-good")];
    first.extend_from_slice(&failed);
    server.push_stream("/v1/memory/watch", &first);
    for _ in 0..2 {
        server.push_stream("/v1/memory/watch", &failed);
    }
    let (tx, rx) = mpsc::channel();
    let _watch = hub.watch_memory("local", 127, move |event| {
        let _ = tx.send(event);
    });
    let next = || {
        rx.recv_timeout(Duration::from_secs(5))
            .expect("a watch event")
    };
    assert!(matches!(next(), MemoryEvent::Version(v) if v.seq == 128));
    for _ in 0..2 {
        assert!(matches!(next(), MemoryEvent::Lost(why) if why.contains("memory replay failed")));
    }
    assert!(matches!(next(), MemoryEvent::Failed(why) if why.contains("memory replay failed")));
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(3)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
    let asked: Vec<_> = server
        .seen_where("GET", "/v1/memory/watch")
        .into_iter()
        .map(|request| request.path)
        .collect();
    assert_eq!(
        asked,
        [
            "/v1/memory/watch?after=127",
            "/v1/memory/watch?after=128",
            "/v1/memory/watch?after=128"
        ]
    );
    hub.shutdown();
}

#[test]
fn a_watch_that_cannot_connect_says_why_and_waits_longer_each_time() {
    let (server, hub) = rig();
    server.set_route("GET", "/v1/memory/watch", 404, json!("memory is off"));
    let (tx, rx) = mpsc::channel();
    let started = std::time::Instant::now();
    let _watch = hub.watch_memory("local", 0, move |event| {
        let _ = tx.send((event, started.elapsed()));
    });
    let mut losses = Vec::new();
    while losses.len() < 3 {
        let (event, at) = rx.recv_timeout(Duration::from_secs(10)).expect("an event");
        let MemoryEvent::Lost(why) = event else {
            panic!("only losses: {event:?}");
        };
        assert!(why.contains("memory is off"), "{why}");
        losses.push(at);
    }
    // half a second, then a second.
    assert!(
        losses[1].saturating_sub(losses[0]) >= Duration::from_millis(450),
        "{losses:?}"
    );
    assert!(
        losses[2].saturating_sub(losses[1]) >= Duration::from_millis(950),
        "{losses:?}"
    );
    hub.shutdown();
}
