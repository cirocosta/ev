//! What the details panel asks of the server, on the wire: a title and a
//! description, the goal's changes, a refresh of the label, and where the
//! journal is.

use crate::fake_server;

use std::sync::mpsc;
use std::time::Duration;

use ev_live::{Command, GoalCommand, Hub, Outcome, Refreshed, RequestError, SessionKey};
use ev_protocol::command::{ExpectGoal, ExpectTitle};
use fake_server::Fault;
use serde_json::{Value, json};

use super::guarded_fixture::{outcome, rig};

#[test]
fn labels_use_the_captured_route_and_publish_the_receipt() {
    use std::sync::Arc;

    use ev_live::{ClientConfig, ClientSource, Config, Source, Wakes};
    use ev_protocol::session_labels::{Label, SetLabels};
    use fake_server::{FakeServer, machine};

    let local = FakeServer::start("local");
    let old = FakeServer::start("ssh:remote");
    let new = FakeServer::start("ssh:remote");
    let path = "/v1/sessions/s1/labels";
    let label = Label {
        id: "0123456789abcdef0123456789abcdef".into(),
        name: "Work".into(),
    };
    let edit = SetLabels {
        request_id: "edit-1".into(),
        expected_incarnation: "first".into(),
        expected_revision: 2,
        labels: vec![label.clone()],
    };
    old.set_route(
        "PUT",
        path,
        200,
        json!({
            "request_id": "edit-1", "revision": 3, "current_revision": 3,
            "labels": [label]
        }),
    );
    for server in [&old, &new] {
        server.set_capabilities(&[ev_protocol::session_labels::CAPABILITY]);
    }
    local.set_machines(vec![
        machine("local", true, None),
        machine("ssh:remote", false, Some(old.path())),
    ]);
    let source = Arc::new(ClientSource::new(
        ClientConfig::new("test-client").socket(local.path()),
    ));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let key = SessionKey::new("ssh:remote", "s1");
    runtime
        .block_on(source.refresh_machine(Arc::clone(&key.machine)))
        .unwrap();
    let route = source.registered_route(&key.machine).unwrap();
    let hub = Hub::new(source.clone(), Wakes::new(|| {}), Config::default());
    let _slot = hub.open(key.clone());
    let id = hub.request_labels(&key, edit.clone(), route.clone());
    let Outcome::LabelsSaved(receipt) = outcome(&hub, &key, id) else {
        panic!("expected labels receipt");
    };
    assert_eq!(receipt.request_id, "edit-1");
    assert_eq!(receipt.revision, 3);
    assert_eq!(receipt.current_revision, 3);
    assert_eq!(receipt.labels, edit.labels);
    let seen = old.seen_where("PUT", path);
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].body, serde_json::to_value(&edit).unwrap());

    local.set_machines(vec![
        machine("local", true, None),
        machine("ssh:remote", false, Some(new.path())),
    ]);
    runtime
        .block_on(source.refresh_machine(Arc::clone(&key.machine)))
        .unwrap();
    let id = hub.request_labels(&key, edit, route);
    assert!(matches!(outcome(&hub, &key, id), Outcome::Failed(_)));
    assert_eq!(old.seen_where("PUT", path).len(), 1);
    assert!(new.seen_where("PUT", path).is_empty());
    hub.shutdown();
}

#[test]
fn a_label_edit_is_refused_by_a_server_without_labels() {
    use std::sync::Arc;

    use ev_live::{ClientConfig, ClientSource, Config, Source, Wakes};
    use ev_protocol::session_labels::SetLabels;
    use fake_server::{FakeServer, machine};

    let local = FakeServer::start("local");
    let old = FakeServer::start("ssh:remote");
    local.set_machines(vec![
        machine("local", true, None),
        machine("ssh:remote", false, Some(old.path())),
    ]);
    let source = Arc::new(ClientSource::new(
        ClientConfig::new("test-client").socket(local.path()),
    ));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let key = SessionKey::new("ssh:remote", "s1");
    runtime
        .block_on(source.refresh_machine(Arc::clone(&key.machine)))
        .unwrap();
    let route = source.registered_route(&key.machine).unwrap();
    let hub = Hub::new(source.clone(), Wakes::new(|| {}), Config::default());
    let _slot = hub.open(key.clone());
    let edit = SetLabels {
        request_id: "edit-1".into(),
        expected_incarnation: "first".into(),
        expected_revision: 0,
        labels: Vec::new(),
    };
    let id = hub.request_labels(&key, edit, route);
    let Outcome::Failed(error) = outcome(&hub, &key, id) else {
        panic!("expected a refusal");
    };
    assert!(
        error
            .to_string()
            .contains("does not support session labels"),
        "{error}"
    );
    assert!(old.seen_where("PUT", "/v1/sessions/s1/labels").is_empty());
    hub.shutdown();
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
    let set = GoalCommand::set("ship it", ExpectGoal::Absent {}, true);
    let GoalCommand::Set { id: goal_id, .. } = set.clone() else {
        panic!("a new goal");
    };
    assert_ne!(goal_id, "");
    let id = hub.request_submit(&key, Command::Goal(set), hub.submit_binding(&key));
    assert_eq!(outcome(&hub, &key, id), Outcome::Accepted);
    let before = ExpectGoal::Matching {
        id: goal_id.clone(),
        objective: "ship it".into(),
        finished: false,
    };
    let after = ExpectGoal::Matching {
        id: goal_id.clone(),
        objective: "ship it now".into(),
        finished: false,
    };
    let changes = [
        GoalCommand::Edit {
            objective: "ship it now".into(),
            expect: before,
        },
        GoalCommand::Pause(after.clone()),
        GoalCommand::Resume(after.clone()),
        GoalCommand::Clear(after),
    ];
    for change in changes {
        let id = hub.request(&key, Command::Goal(change));
        assert_eq!(outcome(&hub, &key, id), Outcome::Accepted);
    }
    assert_eq!(
        server.commands("s1"),
        [
            json!({"type": "goal.set", "id": goal_id, "objective": "ship it", "expected_incarnation": "first", "expect": {"kind":"absent"}, "take_control": true}),
            json!({"type": "goal.edit", "objective": "ship it now", "expected_incarnation": "first", "expect": {"kind":"matching", "id":goal_id, "objective":"ship it"}}),
            json!({"type": "goal.pause", "expected_incarnation": "first", "expect": {"kind":"matching", "id":goal_id, "objective":"ship it now"}}),
            json!({"type": "goal.resume", "expected_incarnation": "first", "expect": {"kind":"matching", "id":goal_id, "objective":"ship it now"}}),
            json!({"type": "goal.clear", "expected_incarnation": "first", "expect": {"kind":"matching", "id":goal_id, "objective":"ship it now"}}),
        ]
    );
    // two new goals do not share an id.
    let (GoalCommand::Set { id: a, .. }, GoalCommand::Set { id: b, .. }) = (
        GoalCommand::set("x", ExpectGoal::Absent {}, false),
        GoalCommand::set("x", ExpectGoal::Absent {}, false),
    ) else {
        panic!("new goals");
    };
    assert_ne!(a, b);
    hub.shutdown();
}

#[test]
fn another_clients_control_refuses_a_goal_change_and_nothing_is_claimed() {
    let (server, hub, key) = rig();
    server.fault([Fault::Refuse(409, "not_controller")]);
    let id = hub.request(
        &key,
        Command::Goal(GoalCommand::Pause(ExpectGoal::Absent {})),
    );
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
