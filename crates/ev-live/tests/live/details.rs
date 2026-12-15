//! What the details panel asks of the server, on the wire: a title and a
//! description, the goal's changes, a refresh of the label, and where the
//! journal is.

use crate::fake_server;

use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ev_live::{
    ClientConfig, ClientSource, Command, Config, GoalCommand, Hub, Outcome, Refreshed,
    RequestError, RequestId, SessionKey, Source, Status, Wakes,
};
use ev_protocol::command::ExpectTitle;
use fake_server::{FakeServer, Fault};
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

fn rig() -> (FakeServer, Hub, SessionKey) {
    let server = FakeServer::start("local");
    server.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    server.set_journal(
        "s1",
        vec![
            json!({"seq": 1, "time": "2026-10-18T10:00:00Z", "type": "session",
                "session": {"id": "s1", "cwd": "/w", "incarnation": "first"}})
            .to_string(),
        ],
    );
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
    let key = SessionKey::new("local", "s1");
    let slot = hub.open(key.clone());
    wait_for("the session is live", || slot.load().status == Status::Live);
    (server, hub, key)
}

fn outcome(hub: &Hub, key: &SessionKey, id: RequestId) -> Outcome {
    let requests = hub.requests();
    wait_for("an outcome", || {
        requests
            .load()
            .outcome(key, id)
            .is_some_and(|o| *o != Outcome::Pending)
    });
    requests.load().outcome(key, id).cloned().unwrap()
}

#[test]
fn a_title_and_a_description_go_out_as_a_meta_change() {
    let (server, hub, key) = rig();
    let edited = ev_protocol::Edited {
        text: "Old".into(),
        client: "c".into(),
        time: None,
    };
    let sent = [
        Command::SetMeta {
            title: Some("New".into()),
            description: None,
            expect_title: None,
        },
        Command::SetMeta {
            title: None,
            description: Some(String::new()),
            expect_title: None,
        },
        Command::SetMeta {
            title: Some(String::new()),
            description: None,
            expect_title: Some(ExpectTitle {
                title: Some(edited),
            }),
        },
    ];
    for command in sent {
        let id = hub.request(&key, command);
        assert_eq!(outcome(&hub, &key, id), Outcome::Accepted);
    }
    let bodies = server.commands("s1");
    assert_eq!(bodies[0], json!({"type": "meta.change", "title": "New"}));
    assert_eq!(bodies[1], json!({"type": "meta.change", "description": ""}));
    assert_eq!(
        bodies[2],
        json!({"type": "meta.change", "title": "",
            "expect": {"title": {"text": "Old", "client": "c", "time": null}}})
    );
    let seen = server.seen_where("POST", "/v1/sessions/s1/commands");
    assert!(seen.iter().all(|s| s.client == "test-client"));
    hub.shutdown();
}

#[test]
fn a_first_title_edit_carries_its_receipt_to_its_request() {
    let (server, hub, key) = rig();
    let title = json!({"text":"New", "client":"test-client", "time":"2026-10-18T10:00:01Z"});
    let path = "/v1/sessions/s1/commands";
    server.set_route(
        "POST",
        path,
        200,
        json!({"seq":3, "title_edit":{"seq":2, "title":title}}),
    );
    let id = hub.request(
        &key,
        Command::SetMeta {
            title: Some("New".into()),
            description: None,
            expect_title: Some(ExpectTitle { title: None }),
        },
    );
    let Outcome::TitleSaved(edit) = outcome(&hub, &key, id) else {
        panic!("the exact title version");
    };
    assert_eq!(
        serde_json::to_value(edit.as_ref()).unwrap(),
        json!({"seq":2, "title":title})
    );
    let seen = server.seen_where("POST", path);
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0].body,
        json!({"type":"meta.change", "title":"New", "expect":{"title":null}})
    );
    hub.shutdown();
}

#[test]
fn unavailable_can_hide_a_guarded_title_save() {
    let (server, hub, key) = rig();
    server.fault([Fault::Refuse(503, "unavailable")]);
    let id = hub.request(
        &key,
        Command::SetMeta {
            title: Some("New".into()),
            description: None,
            expect_title: Some(ExpectTitle { title: None }),
        },
    );
    let Outcome::Failed(error) = outcome(&hub, &key, id) else {
        panic!("the result was uncertain");
    };
    assert!(error.is_uncertain(), "{error}");
    assert_eq!(server.commands("s1").len(), 1);
    hub.shutdown();
}

#[test]
fn every_goal_change_is_its_own_command() {
    let (server, hub, key) = rig();
    let set = GoalCommand::set("ship it");
    let GoalCommand::Set { id: goal_id, .. } = set.clone() else {
        panic!("a new goal");
    };
    assert_ne!(goal_id, "");
    let id = hub.request_submit(&key, Command::Goal(set), hub.submit_binding(&key));
    assert_eq!(outcome(&hub, &key, id), Outcome::Accepted);
    let changes = [
        GoalCommand::Edit {
            objective: "ship it now".into(),
        },
        GoalCommand::Pause,
        GoalCommand::Resume,
        GoalCommand::Clear,
    ];
    for change in changes {
        let id = hub.request(&key, Command::Goal(change));
        assert_eq!(outcome(&hub, &key, id), Outcome::Accepted);
    }
    assert_eq!(
        server.commands("s1"),
        [
            json!({"type": "goal.set", "id": goal_id, "objective": "ship it", "expected_incarnation": "first"}),
            json!({"type": "goal.edit", "objective": "ship it now", "expected_incarnation": "first"}),
            json!({"type": "goal.pause", "expected_incarnation": "first"}),
            json!({"type": "goal.resume", "expected_incarnation": "first"}),
            json!({"type": "goal.clear", "expected_incarnation": "first"}),
        ]
    );
    // two new goals do not share an id.
    let (GoalCommand::Set { id: a, .. }, GoalCommand::Set { id: b, .. }) =
        (GoalCommand::set("x"), GoalCommand::set("x"))
    else {
        panic!("new goals");
    };
    assert_ne!(a, b);
    hub.shutdown();
}

#[test]
fn another_clients_control_refuses_a_goal_change_and_nothing_is_claimed() {
    let (server, hub, key) = rig();
    server.fault([Fault::Refuse(409, "not_controller")]);
    let id = hub.request(&key, Command::Goal(GoalCommand::Pause));
    let Outcome::Failed(error) = outcome(&hub, &key, id) else {
        panic!("refused");
    };
    assert!(error.is_not_controller(), "{error}");
    let types: Vec<Value> = server
        .commands("s1")
        .iter()
        .map(|b| b["type"].clone())
        .collect();
    assert_eq!(types, ["goal.pause"], "no claim, no second try");
    hub.shutdown();
}

fn refreshed(
    hub: &Hub,
    key: &SessionKey,
    replace: Option<ev_protocol::Edited>,
) -> Result<Refreshed, RequestError> {
    let (tx, rx) = mpsc::channel();
    let caller = std::thread::current().id();
    hub.refresh_label(key, replace, move |answer| {
        assert_ne!(std::thread::current().id(), caller, "never the caller's");
        let _ = tx.send(answer);
    });
    rx.recv_timeout(Duration::from_secs(10)).expect("an answer")
}

#[test]
fn a_label_refresh_posts_to_the_label_route_and_returns_the_label() {
    let (server, hub, key) = rig();
    server.set_label(
        "s1",
        json!({"title": "Fresh", "summary": "Sum", "state": "done"}),
    );
    let done = refreshed(&hub, &key, None).expect("refreshed");
    assert_eq!(done.label.title, "Fresh");
    assert_eq!(done.title_reset, Ok(()));
    let label = server.seen_where("POST", "/v1/sessions/s1/label");
    assert_eq!(label.len(), 1);
    assert_eq!(label[0].client, "test-client");
    assert_eq!(label[0].body, Value::Null, "no body");
    assert_eq!(
        server.commands("s1"),
        Vec::<Value>::new(),
        "no reset asked for"
    );
    hub.shutdown();
}

#[test]
fn a_refresh_that_replaces_the_title_clears_it_once_the_label_is_new() {
    let (server, hub, key) = rig();
    let title = ev_protocol::Edited {
        text: "Mine".into(),
        client: "c".into(),
        time: None,
    };
    let done = refreshed(&hub, &key, Some(title)).expect("refreshed");
    assert_eq!(done.title_reset, Ok(()));
    // the label first, then the reset, which names the title it replaces.
    let order: Vec<String> = server
        .seen()
        .into_iter()
        .filter(|s| s.method == "POST")
        .map(|s| s.path)
        .collect();
    assert_eq!(order, ["/v1/sessions/s1/label", "/v1/sessions/s1/commands"]);
    assert_eq!(
        server.commands("s1")[0],
        json!({"type": "meta.change", "title": "",
            "expect": {"title": {"text": "Mine", "client": "c", "time": null}}})
    );
    // a refused reset leaves the new label and says why the title stays.
    server.fault([Fault::Refuse(409, "conflict")]);
    let title = ev_protocol::Edited {
        text: "Newer".into(),
        client: "c".into(),
        time: None,
    };
    let done = refreshed(&hub, &key, Some(title)).expect("the label is new");
    let why = done.title_reset.unwrap_err().to_string();
    assert!(
        why.starts_with("AI label refreshed, but could not replace the custom title"),
        "{why}"
    );
    hub.shutdown();
}

#[test]
fn a_refresh_the_server_refuses_fails_without_a_reset() {
    let (server, hub, _key) = rig();
    let missing = SessionKey::new("local", "nope");
    let error = refreshed(&hub, &missing, None).unwrap_err();
    assert!(error.to_string().contains("no such session"), "{error}");
    let unknown = SessionKey::new("nowhere", "s1");
    assert!(
        refreshed(&hub, &unknown, None)
            .unwrap_err()
            .to_string()
            .contains("nowhere")
    );
    assert_eq!(server.commands("s1"), Vec::<Value>::new());
    hub.shutdown();
}

fn journal(hub: &Hub, key: &SessionKey) -> Result<String, RequestError> {
    let (tx, rx) = mpsc::channel();
    hub.journal_path(key, move |answer| {
        let _ = tx.send(answer);
    });
    rx.recv_timeout(Duration::from_secs(10)).expect("an answer")
}

#[test]
fn the_journal_is_in_the_servers_sessions_directory() {
    let (server, hub, key) = rig();
    assert_eq!(journal(&hub, &key).unwrap(), "/srv/ev/sessions/s1.jsonl");
    server.set_sessions_directory("/srv/ev/sessions/");
    assert_eq!(journal(&hub, &key).unwrap(), "/srv/ev/sessions/s1.jsonl");
    server.set_sessions_directory("");
    assert!(journal(&hub, &key).is_err(), "a server that does not say");
    assert!(journal(&hub, &SessionKey::new("nowhere", "s1")).is_err());
    hub.shutdown();
}
