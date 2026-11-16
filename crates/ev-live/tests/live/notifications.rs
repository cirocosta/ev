//! The notifications of a machine's server, through the hub: the follow
//! and its reconnects, the snapshot it publishes, and the two requests
//! that answer through callbacks.

use crate::fake_server;

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use ev_live::{
    Act, ClientConfig, ClientSource, Config, Hub, Notifications, RequestError, Source, Wakes,
};
use fake_server::FakeServer;
use serde_json::{Value, json};

/// A hub over a fake server, and a channel that learns of each wake.
fn rig() -> (FakeServer, Hub, mpsc::Receiver<()>) {
    let server = FakeServer::start("local");
    let mut config = ClientConfig::new("test-client").socket(server.path());
    config.list_interval = Duration::from_millis(40);
    config.discover_interval = Duration::from_millis(200);
    let (wake, woken) = mpsc::channel();
    let hub = Hub::new(
        Arc::new(ClientSource::new(config)) as Arc<dyn Source>,
        Wakes::new(move || {
            let _ = wake.send(());
        }),
        Config {
            workers: 2,
            client: "test-client".into(),
            shutdown_grace: Duration::from_millis(500),
            ..Config::default()
        },
    );
    (server, hub, woken)
}

fn note(id: &str, minute: u32, read: bool) -> Value {
    json!({
        "id": id, "kind": "approval", "level": "important", "title": format!("title {id}"),
        "created": format!("2026-10-24T09:{minute:02}:00Z"),
        "updated": format!("2026-10-24T09:{minute:02}:00Z"),
        "read": read,
    })
}

/// Waits, woken by the slot, until `done` holds of the snapshot.
fn until(
    hub: &Hub,
    woken: &mpsc::Receiver<()>,
    what: &str,
    done: impl Fn(&Notifications) -> bool,
) -> Arc<Notifications> {
    let slot = hub.notifications();
    loop {
        let snap = slot.load();
        if done(&snap) {
            return snap;
        }
        woken
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("never: {what}"));
        // the UI's part: a wake rearms only once it is taken
        hub.wakes().take();
    }
}

fn ids(snap: &Notifications) -> Vec<String> {
    snap.iter().map(|e| e.notification.id.clone()).collect()
}

fn answer<T: Send + 'static>(ask: impl FnOnce(Box<dyn FnOnce(T) + Send>)) -> T {
    let (tx, rx) = mpsc::channel();
    ask(Box::new(move |answer| {
        let _ = tx.send(answer);
    }));
    rx.recv_timeout(Duration::from_secs(10)).expect("an answer")
}

#[test]
fn a_watch_publishes_the_unread_and_connects_again_with_a_new_snapshot() {
    let (server, hub, woken) = rig();
    server.push_stream(
        "/v1/notifications/events",
        &[
            json!({"type": "snapshot", "notifications": [note("a", 1, false), note("b", 2, true)]}),
            json!({"type": "ping"}),
            json!({"type": "upsert", "notification": note("c", 3, false)}),
        ],
    );
    server.push_stream(
        "/v1/notifications/events",
        &[
            json!({"type": "snapshot", "notifications": [note("c", 3, true), note("d", 4, false)]}),
            json!({"type": "remove", "id": "d"}),
        ],
    );
    hub.notifications().watch(true);
    let watch = hub.watch_notifications("local");
    // the first connection: `b` is read, so it is not listed
    let first = until(&hub, &woken, "the first stream's entries", |s| s.len() == 2);
    assert_eq!(ids(&first), ["c", "a"]);
    assert_eq!(first.unread(), 2);
    assert_eq!(first.get(0).map(|e| &*e.machine), Some("local"));
    // the second connection's snapshot replaces them; its removal empties it
    let last = until(
        &hub,
        &woken,
        "the second stream's end",
        Notifications::is_empty,
    );
    assert_eq!(last.unread(), 0);
    let asked = server.seen_where("GET", "/v1/notifications/events").len();
    assert!(asked >= 2, "connected again: {asked}");
    // stopping takes the machine's entries out, whatever it had
    server.push_stream(
        "/v1/notifications/events",
        &[json!({"type": "snapshot", "notifications": [note("e", 5, false)]})],
    );
    until(&hub, &woken, "the third stream", |s| ids(s) == ["e"]);
    drop(watch);
    until(&hub, &woken, "the entries gone with the watch", |s| {
        s.is_empty()
    });
    hub.shutdown();
}

#[test]
fn marking_read_posts_the_ids_and_says_what_the_server_answered() {
    let (server, hub, _woken) = rig();
    server.set_route("POST", "/v1/notifications/read", 200, json!({}));
    let ids = vec!["a".to_owned(), "session/b".to_owned()];
    let sent = ids.clone();
    answer(|done| hub.read_notifications("local", sent, done)).expect("read");
    let seen = server.seen_where("POST", "/v1/notifications/read");
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].body, json!({"ids": ids}));
    assert_eq!(seen[0].client, "test-client");
    server.set_route(
        "POST",
        "/v1/notifications/read",
        500,
        json!({"error": "the store is read-only", "code": "internal"}),
    );
    let failed = answer(|done| hub.read_notifications("local", vec!["a".into()], done))
        .expect_err("refused");
    assert_eq!(failed, RequestError::new("the store is read-only"));
    let unknown =
        answer(|done| hub.read_notifications("nowhere", vec!["a".into()], done)).expect_err("none");
    assert!(unknown.to_string().contains("nowhere"), "{unknown}");
    hub.shutdown();
}

#[test]
fn an_action_posts_to_the_notifications_route_and_reports_control() {
    let (server, hub, _woken) = rig();
    server.set_route("POST", "/v1/notifications/n1/act", 200, json!({}));
    let act = Act {
        id: "n1".into(),
        state: "approval:1".into(),
        action: "approve".into(),
        key: "k1".into(),
        claim: false,
    };
    answer(|done| hub.act_notification("local", act.clone(), done)).expect("acted");
    let seen = server.seen_where("POST", "/v1/notifications/n1/act");
    assert_eq!(
        seen[0].body,
        json!({"state": "approval:1", "action": "approve", "key": "k1"})
    );
    server.set_route(
        "POST",
        "/v1/notifications/n1/act",
        409,
        json!({"error": "another client controls the session", "code": "not_controller"}),
    );
    let refused =
        answer(|done| hub.act_notification("local", act.clone(), done)).expect_err("held");
    assert!(refused.is_not_controller(), "{refused:?}");
    let claim = Act { claim: true, ..act };
    let _ = answer(|done| hub.act_notification("local", claim, done));
    let sent = server.seen_where("POST", "/v1/notifications/n1/act");
    assert_eq!(
        sent.last().map(|s| s.body["claim"].clone()),
        Some(json!(true))
    );
    hub.shutdown();
}

#[test]
fn a_hub_nobody_asks_runs_no_task_for_notifications() {
    let (_server, hub, _woken) = rig();
    let base = hub.tasks();
    let slot = hub.notifications();
    assert_eq!((slot.load().len(), slot.generation()), (0, 0));
    assert_eq!(hub.tasks(), base);
    hub.shutdown();
}

#[test]
fn the_project_catalog_is_published_merged_and_a_failure_keeps_the_last_answer() {
    let (server, hub, woken) = rig();
    server.set_route(
        "GET",
        "/v1/projects",
        200,
        json!([{"id": "p2", "name": "Billing"}, {"id": "p1", "name": "Atlas"},
               {"id": "p3", "name": "Gone", "archived": true}]),
    );
    let slot = hub.projects();
    slot.watch(true);
    assert!(
        slot.load().is_empty(),
        "nothing is asked until a reader asks"
    );
    hub.refresh_projects("local");
    while slot.load().is_empty() {
        woken
            .recv_timeout(Duration::from_secs(10))
            .expect("a publish");
        hub.wakes().take();
    }
    let names: Vec<_> = slot
        .load()
        .list()
        .iter()
        .map(|p| p.name.to_string())
        .collect();
    assert_eq!(names, ["Atlas", "Billing"]);
    assert_eq!(slot.load().name_of("p2"), Some("Billing"));
    let published = |slot: &ev_live::Slot<ev_live::Projects>, after: u64| {
        while slot.generation() == after {
            woken
                .recv_timeout(Duration::from_secs(10))
                .expect("a publish");
            hub.wakes().take();
        }
    };
    let failed = |slot: &ev_live::Slot<ev_live::Projects>| -> Vec<String> {
        slot.load()
            .failed()
            .iter()
            .map(|(machine, why)| {
                assert!(!why.is_empty(), "{machine} says why");
                machine.to_string()
            })
            .collect()
    };
    let generation = slot.generation();
    server.set_route("GET", "/v1/projects", 500, json!("down"));
    hub.refresh_projects("local");
    // a refusal keeps the last answer and is published beside it, so a
    // reader hears that the ask ended
    published(&slot, generation);
    assert_eq!(slot.load().list().len(), 2);
    assert_eq!(failed(&slot), ["local"]);
    let generation = slot.generation();
    hub.refresh_projects("nowhere");
    published(&slot, generation);
    assert_eq!(slot.load().list().len(), 2);
    assert_eq!(failed(&slot), ["local", "nowhere"]);
    // an answer clears its machine's failure
    let generation = slot.generation();
    server.set_route(
        "GET",
        "/v1/projects",
        200,
        json!([{"id": "p1", "name": "Atlas"}]),
    );
    hub.refresh_projects("local");
    published(&slot, generation);
    assert_eq!(slot.load().list().len(), 1);
    assert_eq!(failed(&slot), ["nowhere"]);
    hub.shutdown();
}
