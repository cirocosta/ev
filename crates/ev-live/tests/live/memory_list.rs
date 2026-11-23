//! A memory panel's watch on the wire: it lists a scope and the open
//! proposals, publishes the rows, applies the fact a change answers
//! before the change's `done` runs, lists again when the store says a
//! fact changed, and tells a write whose answer was lost from a refusal.
//! (A proxy's answer without a code is classified by `failure` in
//! `source/client/requests.rs`, whose unit tests cover it; the fake
//! server puts a code on every refusal.)

use crate::fake_server;

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use ev_live::{
    ClientConfig, ClientSource, Config, Fact, Hub, MemoryAct, MemoryDone, MemoryScope, MemorySnap,
    Source, Wakes,
};
use fake_server::FakeServer;
use serde_json::json;

/// A hub over the fake server, and the channel its wakes signal.
fn rig() -> (FakeServer, Hub, Wakes, mpsc::Receiver<()>) {
    let server = FakeServer::start("local");
    let mut config = ClientConfig::new("test-client").socket(server.path());
    config.list_interval = Duration::from_millis(40);
    config.discover_interval = Duration::from_millis(200);
    let (tx, rx) = mpsc::channel();
    let wakes = Wakes::new(move || {
        let _ = tx.send(());
    });
    let hub = Hub::new(
        Arc::new(ClientSource::new(config)) as Arc<dyn Source>,
        wakes.clone(),
        Config {
            workers: 2,
            client: "test-client".into(),
            shutdown_grace: Duration::from_millis(500),
            ..Config::default()
        },
    );
    (server, hub, wakes, rx)
}

/// Waits for wakes until the panel's snapshot satisfies `done`.
fn until(
    watch: &ev_live::MemoryListWatch,
    wakes: &Wakes,
    woken: &mpsc::Receiver<()>,
    done: impl Fn(&MemorySnap) -> bool,
) -> Arc<MemorySnap> {
    loop {
        let snap = watch.slot().load();
        if done(&snap) {
            return snap;
        }
        woken
            .recv_timeout(Duration::from_secs(10))
            .expect("a publish");
        wakes.take();
    }
}

fn texts(snap: &MemorySnap) -> Vec<String> {
    snap.rows.iter().map(|r| r.fact.text.clone()).collect()
}

fn machine_facts(texts: &[(&str, &str)]) -> serde_json::Value {
    let facts: Vec<_> = texts
        .iter()
        .map(|(id, text)| json!({"id": id, "level": "machine", "text": text}))
        .collect();
    json!({"facts": facts, "seq": 3, "machine": "local"})
}

/// Sends `act` and waits for its end, which must find the snapshot `seen`
/// already says.
fn act(
    watch: &ev_live::MemoryListWatch,
    act: MemoryAct,
    seen: impl Fn(&MemorySnap) -> bool + Send + 'static,
) -> MemoryDone {
    let (tx, rx) = mpsc::channel();
    let slot = watch.slot().clone();
    watch.act(act, move |answer| {
        let published = seen(&slot.load());
        let _ = tx.send((answer, published));
    });
    let (answer, published) = rx.recv_timeout(Duration::from_secs(10)).expect("an end");
    assert!(published, "the rows that follow the answer came first");
    answer
}

fn fact(snap: &MemorySnap, text: &str) -> Arc<Fact> {
    snap.rows
        .iter()
        .find(|r| r.fact.text == text)
        .map(|r| Arc::clone(&r.fact))
        .expect("the fact")
}

#[test]
fn a_panel_lists_its_scope_and_applies_a_change_before_it_answers() {
    let (server, hub, wakes, woken) = rig();
    server.set_route(
        "GET",
        "/v1/memory/facts",
        200,
        machine_facts(&[("a", "uses go"), ("b", "deploys on fridays")]),
    );
    server.set_route(
        "GET",
        "/v1/memory/proposals",
        200,
        json!({"proposals": [
            {"id": "p1", "kind": "forget", "fact": "b", "level": "machine", "text": "deploys on fridays", "reason": "stale"}]}),
    );
    let watch = hub.watch_memory_list(MemoryScope::Machine("local".into()));
    let snap = until(&watch, &wakes, &woken, |s| s.listed);
    assert_eq!(texts(&snap), ["uses go", "deploys on fridays"]);
    assert_eq!(&*snap.suggestions[0].title, "Suggested: Forget");
    assert_eq!(
        server.seen_where("GET", "/v1/memory/facts")[0].path,
        "/v1/memory/facts?level=machine&scope="
    );
    server.set_route(
        "PATCH",
        "/v1/memory/facts/a",
        200,
        json!({"id": "a", "level": "machine", "text": "uses go", "forgotten": true}),
    );
    let forgotten = act(
        &watch,
        MemoryAct::Forget {
            fact: fact(&snap, "uses go"),
        },
        |s| texts(s) == ["deploys on fridays"],
    )
    .expect("forgotten");
    assert!(forgotten.is_some_and(|f| f.forgotten));
    let patch = server.seen_where("PATCH", "/v1/memory/facts/a");
    assert_eq!(patch[0].body, json!({"forgotten": true}));
    // a fact added at the machine's level comes in at once
    server.set_route(
        "POST",
        "/v1/memory/facts",
        200,
        json!({"id": "c", "level": "machine", "text": "uses tabs"}),
    );
    act(
        &watch,
        MemoryAct::Remember {
            text: "uses tabs".into(),
        },
        |s| texts(s) == ["uses tabs", "deploys on fridays"],
    )
    .expect("remembered");
    assert_eq!(
        server.seen_where("POST", "/v1/memory/facts")[0].body,
        json!({"level": "machine", "text": "uses tabs"})
    );
    hub.shutdown();
}

#[test]
fn a_version_of_the_scope_lists_the_store_again() {
    let (server, hub, wakes, woken) = rig();
    server.set_route(
        "GET",
        "/v1/memory/facts",
        200,
        machine_facts(&[("a", "one")]),
    );
    server.set_route("GET", "/v1/memory/proposals", 200, json!({"proposals": []}));
    let watch = hub.watch_memory_list(MemoryScope::Machine("local".into()));
    until(&watch, &wakes, &woken, |s| s.listed);
    // another client adds a fact: the store says so on the watch
    server.set_route(
        "GET",
        "/v1/memory/facts",
        200,
        machine_facts(&[("b", "two"), ("a", "one")]),
    );
    server.push_stream(
        "/v1/memory/watch",
        &[
            json!({"seq": 0}),
            json!({"id": "b", "level": "machine", "text": "two", "change": "add", "seq": 4}),
        ],
    );
    let snap = until(&watch, &wakes, &woken, |s| s.rows.len() == 2);
    assert_eq!(texts(&snap), ["two", "one"]);
    let watched = server.seen_where("GET", "/v1/memory/watch");
    assert_eq!(
        watched[0].path, "/v1/memory/watch?after=3",
        "from the listing"
    );
    hub.shutdown();
}

#[test]
fn a_panel_warns_and_stops_after_repeated_unreadable_replays() {
    let (server, hub, wakes, woken) = rig();
    server.set_route(
        "GET",
        "/v1/memory/facts",
        200,
        machine_facts(&[("a", "one")]),
    );
    server.set_route("GET", "/v1/memory/proposals", 200, json!({"proposals": []}));
    for _ in 0..4 {
        server.push_stream(
            "/v1/memory/watch",
            &[
                json!({"id":"b", "seq":4, "text":42}),
                json!({"id":"c", "seq":5, "level":"machine"}),
                json!({"type":"ready"}),
            ],
        );
    }
    let watch = hub.watch_memory_list(MemoryScope::Machine("local".into()));
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    let warning = loop {
        let snap = watch.slot().load();
        if let Some(error) = &snap.watch_error {
            assert_eq!(texts(&snap), ["one"]);
            assert!(error.contains("unreadable memory watch record"), "{error}");
            break Arc::clone(error);
        }
        let seen = server.seen_where("GET", "/v1/memory/watch");
        assert!(
            seen.len() < 4,
            "a fourth replay without a panel warning: {seen_len}",
            seen_len = seen.len()
        );
        assert!(std::time::Instant::now() < deadline, "no panel warning");
        let _ = woken.recv_timeout(Duration::from_millis(50));
        wakes.take();
    };
    server.set_route(
        "GET",
        "/v1/memory/facts",
        503,
        json!("temporarily unavailable"),
    );
    watch.refresh();
    let snap = until(&watch, &wakes, &woken, |s| s.error.is_some());
    assert_eq!(snap.watch_error.as_ref(), Some(&warning));
    assert_eq!(texts(&snap), ["one"]);
    // wait past the next backoff; there must be no fourth request.
    std::thread::sleep(Duration::from_millis(2200));
    let seen = server.seen_where("GET", "/v1/memory/watch");
    assert_eq!(seen.len(), 3);
    assert!(seen.iter().all(|s| s.path == "/v1/memory/watch?after=3"));
    assert_eq!(watch.slot().load().watch_error.as_ref(), Some(&warning));
    hub.shutdown();
}

#[test]
fn a_write_whose_answer_was_lost_is_uncertain_and_a_refusal_is_not() {
    let (server, hub, wakes, woken) = rig();
    server.set_route(
        "GET",
        "/v1/memory/facts",
        200,
        machine_facts(&[("a", "one")]),
    );
    server.set_route("GET", "/v1/memory/proposals", 200, json!({"proposals": []}));
    let watch = hub.watch_memory_list(MemoryScope::Machine("local".into()));
    let snap = until(&watch, &wakes, &woken, |s| s.listed);
    let one = fact(&snap, "one");
    let edit = |text: &str| MemoryAct::Edit {
        fact: Arc::clone(&one),
        text: text.into(),
    };
    // the server said no, in its own words: nothing changed
    server.set_route(
        "PATCH",
        "/v1/memory/facts/a",
        400,
        json!({"error": "a fact is at most two sentences", "code": "invalid"}),
    );
    let refused = act(&watch, edit("long"), |_| true).unwrap_err();
    assert!(!refused.is_uncertain(), "{refused}");
    assert!(refused.to_string().contains("two sentences"), "{refused}");
    // the decision went out and the connection was cut before the answer
    server.set_drop_puts(true);
    let cut = act(
        &watch,
        MemoryAct::Decide {
            id: "p1".into(),
            accept: true,
        },
        |_| true,
    )
    .unwrap_err();
    assert!(cut.is_uncertain(), "{cut}");
    // the connection ends without an answer: the edit may have been made
    server.set_drop_puts(false);
    server.set_down(true);
    let lost = act(&watch, edit("short"), |_| true).unwrap_err();
    assert!(lost.is_uncertain(), "{lost}");
    hub.shutdown();
}
