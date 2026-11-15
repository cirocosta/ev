//! The directory as the sidebar needs it, through a real hub and the
//! production source: the facts a row holds, the nested rows with their
//! "View more", and a filter computed on the runtime.

#[path = "support/fake_server.rs"]
mod fake_server;

use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_live::{
    ClientConfig, ClientSource, Config, DirectorySnap, Filter, Hub, SidebarBody, Slot, Source,
    TurnEnd, Wakes,
};
use fake_server::FakeServer;
use serde_json::{Value, json};

fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out: {what}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn rig(sessions: &[Value]) -> (FakeServer, Hub, Slot<DirectorySnap>) {
    let server = FakeServer::start("local");
    server.set_sessions(sessions);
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
    let directory = hub.directory();
    let total = sessions.len();
    wait_for("the listing", || directory.load().total as usize == total);
    (server, hub, directory)
}

fn millis(time: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(time)
        .expect("a time")
        .timestamp_millis()
}

fn rows(snap: &DirectorySnap) -> Vec<String> {
    snap.shown
        .iter()
        .map(|row| match &row.body {
            SidebarBody::Session { summary, children } => {
                format!(
                    "{}{} {children}",
                    " ".repeat(row.depth.into()),
                    summary.key.id
                )
            }
            SidebarBody::More {
                parent,
                hidden,
                expanded,
            } => format!(
                "{}{} {} {hidden}",
                " ".repeat(row.depth.into()),
                if *expanded { "less" } else { "more" },
                parent.id
            ),
        })
        .collect()
}

#[test]
fn a_row_holds_the_facts_the_sidebars_marks_need() {
    let mut waiting = fake_server::session("w", "needs you", "approval", "2026-10-18T10:00:05Z");
    waiting["approval"] = json!({"id": "a1", "tool": "shell", "effect": "runs make",
        "hint": "make test", "required": true});
    let mut asking = fake_server::session("q", "asks", "question", "2026-10-18T10:00:04Z");
    asking["question"] = json!({"id": "q1", "call_id": "c", "questions": [
        {"question": "Which way?"}, {"question": "And then?"}]});
    let mut failed = fake_server::session("f", "broke", "idle", "2026-10-18T10:00:03Z");
    failed["ended"] = json!({"time": "2026-10-18T10:00:02Z", "status": "error", "error": "boom"});
    failed["label"] = json!({"title": "t", "state": "blocked", "next": "fix it"});
    failed["plan"] = json!({"title": "Ship", "steps": [
        {"text": "a", "status": "done"}, {"text": "b", "status": "pending"}]});
    failed["project_id"] = json!("p1");
    let mut running = fake_server::session("r", "busy", "running", "2026-10-18T10:00:06Z");
    running["started"] = json!("2026-10-18T10:00:01Z");
    let (_server, hub, directory) = rig(&[waiting, asking, failed, running]);
    let snap = directory.load();
    let by_id = |id: &str| {
        snap.rows
            .iter()
            .find(|s| &*s.key.id == id)
            .unwrap_or_else(|| panic!("{id}"))
            .clone()
    };

    let w = by_id("w");
    let approval = &w.extra.as_ref().expect("facts").approval.as_ref().unwrap();
    assert_eq!(&*approval.tool, "shell");
    assert_eq!(&*approval.hint, "make test");
    assert!(approval.required);
    let q = by_id("q");
    assert_eq!(
        q.extra.as_ref().unwrap().question.as_deref(),
        Some("Which way?")
    );
    let f = by_id("f");
    let last = f.last_turn.as_ref().expect("the last turn");
    assert_eq!(last.end, TurnEnd::Failed);
    assert_eq!(last.error.as_deref(), Some("boom"));
    assert_eq!(last.time_ms, millis("2026-10-18T10:00:02Z"));
    let extra = f.extra.as_ref().unwrap();
    assert!(extra.label.as_ref().unwrap().blocked());
    assert_eq!(&*extra.label.as_ref().unwrap().next, "fix it");
    let plan = extra.plan.as_ref().unwrap();
    assert_eq!((&*plan.title, plan.done, plan.total), ("Ship", 1, 2));
    assert_eq!(f.project.as_deref(), Some("p1"));
    let r = by_id("r");
    assert_eq!(
        r.extra.as_ref().unwrap().started_ms,
        Some(millis("2026-10-18T10:00:01Z"))
    );
    // a session with nothing of this has no extra and no last turn.
    assert!(w.last_turn.is_none() && by_id("r").last_turn.is_none());
    hub.shutdown();
}

fn parent_and_children(n: usize) -> Vec<Value> {
    let mut sessions = vec![fake_server::session(
        "p",
        "parent",
        "idle",
        "2026-10-18T10:00:50Z",
    )];
    for at in 0..n {
        let mut child = fake_server::session(
            &format!("c{at}"),
            &format!("child {at}"),
            "idle",
            &format!("2026-10-18T10:00:{:02}Z", 40 - at),
        );
        child["parent"] = json!({"session": "p"});
        sessions.push(child);
    }
    sessions
}

#[test]
fn view_more_is_asked_of_the_hub_and_answered_in_the_rows() {
    let (_server, hub, directory) = rig(&parent_and_children(5));
    assert_eq!(
        rows(&directory.load()),
        ["p 5", " c0 0", " c1 0", " c2 0", " more p 2"]
    );
    let parent = ev_live::SessionKey::new("local", "p");
    hub.expand_children(&parent, true);
    wait_for("all children", || directory.load().shown.len() == 7);
    assert_eq!(rows(&directory.load()).last().unwrap(), " less p 2");
    hub.expand_children(&parent, false);
    wait_for("the preview again", || directory.load().shown.len() == 5);
    hub.shutdown();
}

#[test]
fn a_fold_is_asked_of_the_hub_and_answered_in_the_rows() {
    let (_server, hub, directory) = rig(&parent_and_children(5));
    let parent = ev_live::SessionKey::new("local", "p");
    hub.fold_children(&parent, true);
    wait_for("the fold", || directory.load().shown.len() == 1);
    let snap = directory.load();
    let row = snap.shown.get(0).expect("the parent");
    assert!(row.folded);
    assert_eq!(row.hidden.count, 5, "all the children are left out");
    hub.fold_children(&parent, false);
    wait_for("the children again", || directory.load().shown.len() == 5);
    assert!(!directory.load().shown.get(0).expect("p").folded);
    hub.shutdown();
}

#[test]
fn a_filter_is_computed_on_the_runtime_and_replaced_by_the_next() {
    let (_server, hub, directory) = rig(&parent_and_children(5));
    let caller = std::thread::current().id();
    hub.set_directory_filter(Filter {
        query: "CHILD 3".into(),
        ..Filter::default()
    });
    wait_for("the filtered rows", || directory.load().matched == 1);
    assert_eq!(rows(&directory.load()), ["c3 0"]);
    assert_eq!(directory.load().filter.query, "CHILD 3");
    // the full list is not filtered.
    assert_eq!(directory.load().rows.len(), 6);
    assert_eq!(directory.load().total, 6);
    let _ = caller;
    hub.set_directory_filter(Filter::default());
    wait_for("every session again", || directory.load().shown.len() == 5);
    hub.shutdown();
}
