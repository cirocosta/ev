//! Plan mode on the data plane: the commands that switch it and hand the
//! plan over, on the wire; how a failure after the request left is told
//! from a refusal; and the facts the Plan line reads from the snapshot.

use crate::fake_server;

use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_live::{
    ClientConfig, ClientSource, Command, Config, Folder, Hub, Outcome, RequestId, SessionKey,
    SessionSnap, Signal, Source, Status, Wakes,
};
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

fn implement(id: &str) -> Command {
    Command::ImplementPlan {
        id: id.into(),
        plan: Arc::new(ev_protocol::FileContent {
            path: ".ev.local/plans/s1.md".into(),
            version: "v7".into(),
            content: "# Plan\nDo it.".into(),
            git_head: None,
        }),
    }
}

#[test]
fn planning_and_handoff_use_the_server_commands() {
    let (server, hub, key) = rig();
    for command in [
        Command::Planning { enabled: true },
        Command::Planning { enabled: false },
        implement("in-1"),
    ] {
        let selecting = matches!(command, Command::Planning { .. });
        let id = hub.request(&key, command);
        let outcome = outcome(&hub, &key, id);
        if selecting {
            assert!(matches!(outcome, Outcome::PlanningSaved(receipt) if receipt.seq == 1));
        } else {
            assert_eq!(outcome, Outcome::Accepted);
        }
    }
    let bodies = server.commands("s1");
    assert_eq!(bodies[0], json!({"type": "planning.set", "enabled": true}));
    assert_eq!(bodies[1], json!({"type": "planning.set", "enabled": false}));
    let handoff = &bodies[2];
    assert_eq!(handoff["type"], "input.submit");
    assert_eq!(handoff["id"], "in-1");
    assert_eq!(handoff["text"], "Implement the saved plan.");
    assert_eq!(handoff["mode"], "steer");
    assert_eq!(
        handoff["implementation"],
        json!({"version": "v7", "content": "# Plan\nDo it.", "goal": true})
    );
    hub.shutdown();
}

#[test]
fn an_unresolved_staged_queue_can_retry_the_exact_guarded_input() {
    for (fault, expected_planning) in [
        (Fault::Drop, true),
        (Fault::Refuse(503, "unavailable"), false),
    ] {
        let (server, hub, key) = rig();
        let command = Command::PlanQueue {
            id: "staged".into(),
            text: "draft".into(),
            lineage: "journal".into(),
            expected_planning,
            attachments: Vec::new(),
        };
        let body = json!({
            "type": "input.submit_plan",
            "lineage": "journal",
            "expected_planning": expected_planning,
            "input": {"id": "staged", "text": "draft", "mode": "queue", "expected_incarnation": "first"},
        });

        server.fault([fault.clone(), fault.clone(), fault]);
        let id = hub.request(&key, command.clone());
        let Outcome::Failed(error) = outcome(&hub, &key, id) else {
            panic!("expected an uncertain outcome");
        };
        assert!(error.is_uncertain(), "expected uncertain: {error}");
        assert_eq!(
            server.commands("s1"),
            [body.clone(), body.clone(), body.clone()]
        );

        // an older server rejects the unknown field; never send an unguarded fallback.
        server.fault([Fault::Refuse(400, "invalid")]);
        let id = hub.request(&key, command);
        let Outcome::Failed(error) = outcome(&hub, &key, id) else {
            panic!("expected a definite refusal");
        };
        assert!(
            !error.is_uncertain(),
            "expected a definite refusal: {error}"
        );
        assert_eq!(
            server.commands("s1"),
            [body.clone(), body.clone(), body.clone(), body]
        );
        hub.shutdown();
    }
}

#[test]
fn explicit_steer_names_the_turn_on_the_wire() {
    let (server, hub, key) = rig();
    let id = hub.request(
        &key,
        Command::Steer {
            id: "steer-1".into(),
            text: "adjust the current turn".into(),
            turn: "turn-a".into(),
            attachments: Vec::new(),
        },
    );
    assert_eq!(outcome(&hub, &key, id), Outcome::Accepted);
    let bodies = server.commands("s1");
    assert_eq!(bodies[0]["mode"], "steer");
    assert_eq!(bodies[0]["turn"], "turn-a");
    hub.shutdown();
}

#[test]
fn a_refusal_with_a_code_is_a_failure_and_never_uncertain() {
    let (server, hub, key) = rig();
    for command in [Command::Planning { enabled: true }, implement("in-2")] {
        server.fault([Fault::Refuse(409, "conflict")]);
        let id = hub.request(&key, command);
        let Outcome::Failed(error) = outcome(&hub, &key, id) else {
            panic!("refused");
        };
        assert!(!error.is_uncertain(), "{error}");
        assert!(!error.is_not_controller(), "{error}");
    }
    hub.shutdown();
}

#[test]
fn the_servers_unresolved_outcome_is_uncertain_not_a_refusal() {
    // `implement_plan` answers 503 `unavailable` when it cannot tell
    // whether the input was recorded: "retry the exact input"
    let (server, hub, key) = rig();
    // only a guarded handoff can retry across a lost response.
    for (command, tries) in [
        (Command::Planning { enabled: true }, 1),
        (implement("in-4"), 3),
    ] {
        server.fault((0..tries).map(|_| Fault::Refuse(503, "unavailable")));
        let before = server.commands("s1").len();
        let id = hub.request_submit(&key, command, hub.submit_binding(&key));
        let Outcome::Failed(error) = outcome(&hub, &key, id) else {
            panic!("failed");
        };
        assert_eq!(server.commands("s1").len() - before, tries);
        assert!(error.is_uncertain(), "{error}");
    }
    hub.shutdown();
}

#[test]
fn a_cut_handoff_keeps_its_pending_row_and_a_refused_one_loses_it() {
    let (server, hub, key) = rig();
    let slot = hub.open(key.clone());
    // sent three times through a cut, then uncertain: the row stays
    server.fault((0..3).map(|_| Fault::Drop));
    let id = hub.request_submit(&key, implement("in-5"), hub.submit_binding(&key));
    let Outcome::Failed(error) = outcome(&hub, &key, id) else {
        panic!("failed");
    };
    assert!(error.is_uncertain(), "{error}");
    // the outcome is told before the snapshot that marks the row: wait
    // for the mark, not for the row the send had already put there
    wait_for("the row marked uncertain", || {
        slot.load().pending.iter().any(|row| row.uncertain)
    });
    let rows = slot.load().pending.clone();
    assert_eq!(rows.len(), 1, "the server may hold it: {rows:?}");
    assert_eq!(&*rows[0].id, "in-5");
    assert!(rows[0].uncertain && !rows[0].recorded, "{rows:?}");
    // a refusal means the server holds nothing: the row goes
    server.fault([Fault::Refuse(409, "conflict")]);
    let id = hub.request_submit(&key, implement("in-6"), hub.submit_binding(&key));
    assert!(matches!(outcome(&hub, &key, id), Outcome::Failed(_)));
    wait_for("the refused row to go", || {
        slot.load().pending.iter().all(|row| &*row.id != "in-6")
    });
    assert_eq!(slot.load().pending.len(), 1);
    hub.shutdown();
}

#[test]
fn a_cut_connection_after_a_mode_switch_is_uncertain() {
    let (server, hub, key) = rig();
    server.fault([Fault::Drop]);
    let id = hub.request(&key, Command::Planning { enabled: true });
    let Outcome::Failed(error) = outcome(&hub, &key, id) else {
        panic!("failed");
    };
    assert!(error.is_uncertain(), "{error}");
    // the switch is sent once: no second planning.set went out
    assert_eq!(server.commands("s1").len(), 1);
    hub.shutdown();
}

#[test]
fn a_cut_after_a_goal_change_or_a_stop_is_uncertain_too() {
    // they are sent once and never repeated: a cut says nothing of whether
    // the server acted
    let (server, hub, key) = rig();
    for command in [
        Command::Goal(ev_live::GoalCommand::Pause),
        Command::Interrupt {
            turn: String::new(),
        },
    ] {
        server.fault([Fault::Drop]);
        let id = hub.request(&key, command);
        let Outcome::Failed(error) = outcome(&hub, &key, id) else {
            panic!("failed");
        };
        assert!(error.is_uncertain(), "{error}");
    }
    // a refusal with the server's code stays a refusal
    server.fault([Fault::Refuse(409, "conflict")]);
    let id = hub.request(&key, Command::Goal(ev_live::GoalCommand::Resume));
    let Outcome::Failed(error) = outcome(&hub, &key, id) else {
        panic!("failed");
    };
    assert!(!error.is_uncertain(), "{error}");
    hub.shutdown();
}

#[test]
fn a_proxy_answer_without_a_server_code_is_uncertain() {
    let (server, hub, key) = rig();
    server.fault([Fault::Refuse(502, "")]);
    let id = hub.request(&key, Command::Planning { enabled: false });
    let Outcome::Failed(error) = outcome(&hub, &key, id) else {
        panic!("failed");
    };
    assert!(error.is_uncertain(), "{error}");
    hub.shutdown();
}

#[test]
fn the_handoff_is_sent_again_with_its_input_id_after_a_cut() {
    let (server, hub, key) = rig();
    server.fault([Fault::Drop]);
    let id = hub.request_submit(&key, implement("in-3"), hub.submit_binding(&key));
    assert_eq!(outcome(&hub, &key, id), Outcome::Accepted);
    let commands = server.commands("s1");
    assert_eq!(commands.len(), 2);
    assert_eq!(commands[0]["id"], "in-3");
    assert_eq!(commands[0]["expected_incarnation"], "first");
    assert_eq!(commands[1], commands[0]);
    hub.shutdown();
}

fn event(seq: u64, kind: &str, payload: &Value) -> Signal {
    let time = format!("2026-10-18T22:{:02}:{:02}+02:00", seq / 60, seq % 60);
    let mut value = json!({"seq": seq, "time": time, "type": kind});
    value[kind.replace('.', "_")] = payload.clone();
    Signal::Event(Box::new(serde_json::from_value(value).expect("event")))
}

fn snap(folder: &mut Folder) -> SessionSnap {
    folder.snapshot(Duration::ZERO)
}

#[test]
fn the_snapshot_names_the_mode_the_path_and_what_would_refuse_a_switch() {
    let mut folder = Folder::new("p1".into());
    folder.apply([event(1, "session", &json!({"id": "p1", "cwd": "/w"}))]);
    let idle = snap(&mut folder);
    assert!(idle.facts.planning.is_none());
    assert_eq!(idle.facts.planning_busy, None);

    folder.apply([event(
        2,
        "planning",
        &json!({"enabled": true, "client": "c"}),
    )]);
    let on = snap(&mut folder);
    let plan = on.facts.planning.as_ref().expect("the mode is on");
    assert!(plan.enabled);
    assert_eq!(plan.path, ".ev.local/plans/p1.md");
    assert!(plan.proposal.is_none());

    folder.apply([
        event(
            3,
            "input",
            &json!({"id": "i1", "text": "go", "mode": "queue"}),
        ),
        event(4, "turn.start", &json!({"id": "t1"})),
    ]);
    let busy = snap(&mut folder);
    assert_eq!(busy.facts.planning_selection_blocker, None);
    assert_eq!(
        busy.facts.planning_busy,
        Some("Plan mode requires an idle, open session; stop or finish pending work first")
    );
    let select = |seq, enabled| event(seq, "planning", &json!({"enabled":enabled}));
    folder.apply([select(5, false)]);
    let pending = snap(&mut folder);
    assert_eq!(pending.facts.planning_pending, Some(false));
    assert!(pending.facts.planning.as_ref().unwrap().enabled);
    folder.apply([select(6, true)]);
    assert_eq!(snap(&mut folder).facts.planning_pending, None);
    folder.apply([
        select(7, false),
        event(8, "turn.end", &json!({"id":"t1","status":"done"})),
        event(9, "turn.start", &json!({"id":"t2"})),
    ]);
    let next = snap(&mut folder);
    assert_eq!(next.facts.planning_pending, None);
    assert!(!next.facts.planning.as_ref().unwrap().enabled);
}

#[test]
fn a_cut_retries_the_guarded_input_but_a_refusal_does_not() {
    for command in [
        Command::Submit {
            id: "queue".into(),
            text: "draft".into(),
            mode: ev_live::SubmitMode::Queue,
            attachments: Vec::new(),
        },
        Command::Steer {
            id: "steer".into(),
            text: "draft".into(),
            turn: "t1".into(),
            attachments: Vec::new(),
        },
    ] {
        let (server, hub, key) = rig();
        server.fault([Fault::Drop, Fault::Drop, Fault::Drop]);
        let id = hub.request(&key, command.clone());
        let Outcome::Failed(error) = outcome(&hub, &key, id) else {
            panic!("expected uncertain outcome");
        };
        assert!(error.is_uncertain(), "{error}");
        let bodies = server.commands("s1");
        assert_eq!(bodies.len(), 3);
        assert_eq!(bodies[0]["expected_incarnation"], "first");
        assert!(bodies.iter().all(|body| body == &bodies[0]));
        hub.shutdown();

        let (server, hub, key) = rig();
        server.fault([Fault::Refuse(409, "not_controller")]);
        let id = hub.request(&key, command);
        let Outcome::Failed(error) = outcome(&hub, &key, id) else {
            panic!("expected refusal");
        };
        assert!(
            error.is_not_controller() && !error.is_uncertain(),
            "{error}"
        );
        assert_eq!(server.commands("s1").len(), 1);
        hub.shutdown();
    }
}
