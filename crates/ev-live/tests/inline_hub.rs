//! The hub's side of inlined children: it follows a child while the
//! child is open in a parent and releases it after, sharing the follow
//! with a tab, against a fake server.

#[path = "support/fake_server.rs"]
mod fake_server;

use std::sync::Arc;
use std::time::Duration;

use ev_live::{
    ClientConfig, ClientSource, Config, Hub, RowBody, SessionKey, SessionSnap, Source, Status,
    Wakes,
};
use ev_protocol::{Event, child_id};
use serde_json::{Value, json};

fn raw(seq: u64, kind: &str, payload: Value) -> Event {
    let mut event =
        json!({"seq":seq,"time":format!("2026-11-01T12:00:{:02}Z", seq % 60),"type":kind});
    event[kind.replace('.', "_")] = payload;
    serde_json::from_value(event).expect("event")
}

fn number(events: Vec<Event>) -> Vec<Event> {
    events
        .into_iter()
        .zip(1u64..)
        .map(|(mut event, seq)| {
            event.seq = seq;
            event
        })
        .collect()
}

fn lines(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .map(|e| serde_json::to_string(e).expect("line"))
        .collect()
}

fn parent_events(parent: &str, call: &str) -> Vec<Event> {
    let child = child_id(parent, call);
    number(vec![
        raw(1, "session", json!({"id": parent, "cwd": "/w"})),
        raw(2, "turn.start", json!({"id": "t1"})),
        raw(
            0,
            "message",
            json!({"role":"assistant","tool_calls":[{"id":call,"name":"subagent",
                "arguments":{"task":"work"}}]}),
        ),
        raw(
            0,
            "delegation",
            json!({"action":"start","child":child,"call":call,"task":"work",
                "permissions":"ask","status":"running"}),
        ),
        raw(
            0,
            "message",
            json!({"role":"tool","tool_call_id":call,"text":"handle"}),
        ),
    ])
}

fn child_events(id: &str, parent: &str, call: &str) -> Vec<Event> {
    number(vec![
        raw(
            1,
            "session",
            json!({"id": id, "cwd": "/w", "parent": {"session": parent, "call": call}}),
        ),
        raw(2, "turn.start", json!({"id": "ct1"})),
        raw(
            0,
            "message",
            json!({"role":"user","text":"the child's task"}),
        ),
        raw(0, "message", json!({"role":"assistant","text":"one"})),
    ])
}

fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let start = std::time::Instant::now();
    while !check() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out: {what}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn texts(snap: &SessionSnap) -> Vec<String> {
    snap.rows
        .iter()
        .filter_map(|row| match &*row.body {
            RowBody::Text(block) => Some(block.text.to_string()),
            _ => None,
        })
        .collect()
}

#[test]
fn the_hub_follows_a_child_while_it_is_open_and_releases_it() {
    let server = fake_server::FakeServer::start("m");
    let parent_id = "p";
    let child = child_id(parent_id, "call");
    server.set_journal(parent_id, lines(&parent_events(parent_id, "call")));
    let child_journal = child_events(&child, parent_id, "call");
    server.set_journal(&child, lines(&child_journal));
    let mut config = ClientConfig::new("test-client").socket(server.path());
    config.list_interval = Duration::from_millis(40);
    config.discover_interval = Duration::from_millis(200);
    let hub = Hub::new(
        Arc::new(ClientSource::new(config)) as Arc<dyn Source>,
        Wakes::new(|| {}),
        Config {
            workers: 2,
            client: "test-client".into(),
            publish_interval: Duration::from_millis(2),
            retain_closed: 0,
            shutdown_grace: Duration::from_millis(500),
        },
    );
    let pkey = SessionKey::new("m", parent_id);
    let ckey = SessionKey::new("m", &child);
    let slot = hub.open(pkey.clone());
    wait_for("the parent is live", || slot.load().status == Status::Live);
    let call = slot
        .load()
        .rows
        .iter()
        .find(|row| matches!(&*row.body, RowBody::Child(_)))
        .map(|row| row.id)
        .expect("a Child row");
    let closed_rows = slot.load().rows.len();
    assert_eq!(server.open_streams(), 1);

    hub.inline_child(&pkey, call, true);
    wait_for("the child's rows", || {
        texts(&slot.load()).contains(&"one".to_owned())
    });
    assert_eq!(server.open_streams(), 2, "the child is followed");
    assert_eq!(ev_live::row::duplicate_id(&slot.load().rows), None);

    // an event of the child reaches the parent's rows.
    let seq = child_journal.len() as u64 + 1;
    let two = raw(seq, "message", json!({"role":"assistant","text":"two"}));
    server.push(&child, &serde_json::to_string(&two).unwrap());
    wait_for("the child's event", || {
        texts(&slot.load()).contains(&"two".to_owned())
    });

    // a tab that opens the child shares the hub's follow of it.
    let tab = hub.open(ckey.clone());
    wait_for("the tab", || tab.load().status == Status::Live);
    assert_eq!(server.open_streams(), 2, "one follow, shared");

    // closing it takes the rows out; the child runs, so it stays.
    hub.inline_child(&pkey, call, false);
    wait_for("the rows are gone", || {
        slot.load().rows.len() == closed_rows
    });
    assert_eq!(server.open_streams(), 2);
    // the tab goes and the child ends: nothing needs it.
    let end = raw(seq + 1, "turn.end", json!({"id":"ct1","status":"done"}));
    server.push(&child, &serde_json::to_string(&end).unwrap());
    wait_for("the child is done", || !tab.load().running);
    hub.close(&ckey);
    wait_for("the follow is released", || server.open_streams() == 1);

    // opened again, and the parent's tab closes: every child goes.
    hub.inline_child(&pkey, call, true);
    wait_for("shown again", || slot.load().rows.len() > closed_rows);
    wait_for("followed again", || server.open_streams() == 2);
    hub.close(&pkey);
    wait_for("nothing is followed", || server.open_streams() == 0);
    hub.shutdown();
}
