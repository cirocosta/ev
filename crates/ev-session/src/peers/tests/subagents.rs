//! The `subagent` tool's waits on several children, and the bound on the
//! report a finished child delivers to its parent.
use super::*;

fn steer(text: &str) -> Input {
    Input {
        mode: "steer".into(),
        ..input(text)
    }
}
pub(super) fn child_of(parent: &Session, call: &str) -> String {
    ev_protocol::child_id(&id_of(parent), call)
}
/// A reply that starts one child per model, each under its model's name
/// and on its machine.
pub(super) fn spawn(cwd: &std::path::Path, models: &[(&str, &str)]) -> Message {
    Message {
        role: "assistant".into(),
        tool_calls: models
            .iter()
            .map(|(model, machine)| ToolCall {
                id: (*model).into(),
                name: "subagent".into(),
                arguments: json!({"task":"work","cwd":cwd,"provider":"test","model":model,"machine":machine}),
            })
            .collect(),
        ..Message::default()
    }
}
pub(super) fn hold(script: &Script) {
    script.release.store(false, Ordering::Release);
}
pub(super) fn release(script: &Script) {
    script.release.store(true, Ordering::Release);
}
pub(super) fn recorded(session: &Session, found: impl Fn(&Value) -> bool) -> Option<usize> {
    session.events().iter().position(found)
}
fn finished(child: &str) -> impl Fn(&Value) -> bool {
    move |e| e["delegation"]["child"] == child && e["delegation"]["status"] == "done"
}
fn answered(call: &'static str) -> impl Fn(&Value) -> bool {
    move |e| text(&e["message"], "tool_call_id") == call
}

/// A report of `lines` lines, about 17 bytes each, that all differ, so a
/// recovered middle is known from a repeated start.
fn report_of(lines: usize) -> String {
    (0..lines).fold(String::new(), |mut report, n| {
        let _ = writeln!(report, "finding {n}: é");
        report
    })
}
/// About 49 KiB: over the bound the model reads, within the stored cap.
fn long_report() -> String {
    report_of(3000)
}
/// About 83 KiB: over the 64 KiB a parent stores of a report.
fn huge_report() -> String {
    report_of(5000)
}
/// A parent that started one child, `model`, which answered `report`, and
/// that was delivered the result.
fn delivered_parent(fixture: &Fixture, model: &str, report: &str) -> (Arc<Session>, String) {
    let parent = fixture.session("reader", &new_id(), None);
    let child = child_of(&parent, model);
    fixture.script(model).reply(Message {
        role: "assistant".into(),
        text: report.into(),
        ..Message::default()
    });
    fixture
        .script("reader")
        .reply(spawn(&fixture.root, &[(model, "")]));
    parent.submit("client", input("delegate")).unwrap();
    wait(|| {
        text(&parent.info(), "status") == "idle"
            && lock(&parent.inner)
                .state
                .view
                .delegations()
                .first()
                .is_some_and(|d| d.delivered)
    });
    (parent, child)
}
/// The report of `child` put together again from what the parent's model
/// read of it and from the pages the handle in that message names.
fn recovered(parent: &Arc<Session>, child: &str) -> String {
    let read = lock(&parent.inner).state.messages();
    let delivery = read
        .iter()
        .find(|m| m.text.starts_with(&format!("Subagent {child} ")))
        .unwrap();
    let (kept, notice) = delivery.text.rsplit_once("\n\n[report clipped: ").unwrap();
    let mut report = kept.split_once("):\n").unwrap().1.to_owned();
    assert!(report.len() <= ev_protocol::DELEGATION_REPORT_BOUND);
    assert!(
        notice.contains(&format!(
            "session {child}: read the rest with session_read, report true, after {}]",
            report.len()
        )),
        "{notice}"
    );
    let mut pages = 0;
    loop {
        let after = report.len();
        let page = native(
            parent,
            "session_read",
            json!({"session":child,"report":true,"after":after}),
        );
        assert!(!page.failed, "{}", page.text);
        let page: Value = serde_json::from_str(&page.text).unwrap();
        assert_eq!(page["offset"], after);
        assert_eq!(page["status"], "done");
        report.push_str(text(&page, "text"));
        assert_eq!(page["next_after"], report.len());
        pages += 1;
        if page["has_more"] != true {
            assert_eq!(page["total_bytes"], report.len());
            // the middle took more than one bounded page.
            assert!(pages > 1);
            return report;
        }
    }
}

/// A parent whose turn started the children `fast` and `slow`, both held
/// before their answer, and now waits on what `arguments` names of them.
fn waiting_parent(
    fixture: &Fixture,
    arguments: impl FnOnce(&str, &str) -> Value,
) -> (Arc<Session>, String, String) {
    let parent = fixture.session("waiter", &new_id(), None);
    let (fast, slow) = (child_of(&parent, "fast"), child_of(&parent, "slow"));
    hold(&fixture.script("fast"));
    hold(&fixture.script("slow"));
    let script = fixture.script("waiter");
    script.reply(spawn(&fixture.root, &[("fast", ""), ("slow", "")]));
    script.reply(call("wait", "subagent", arguments(&fast, &slow)));
    parent.submit("client", input("delegate and wait")).unwrap();
    wait(|| recorded(&parent, |e| e["message"]["tool_calls"][0]["id"] == "wait").is_some());
    // a spawned child starts its turn on its own: the parent can wait first.
    for child in [&fast, &slow] {
        wait(|| {
            fixture
                .manager
                .get(child)
                .is_ok_and(|child| child.info()["status"] == "running")
        });
    }
    (parent, fast, slow)
}
#[test]
fn parent_cascade_archive_conflict_names_every_child() {
    let fixture = Fixture::new();
    let (parent, fast, slow) = waiting_parent(&fixture, |_, _| json!({}));
    let id = id_of(&parent);
    let conflict = fixture.manager.archive(&id, "client", true).unwrap_err();
    assert_eq!(conflict.code, ErrorCode::ChildBlockers);
    let ids: Vec<_> = conflict
        .children
        .unwrap()
        .into_iter()
        .map(|child| child.id)
        .collect();
    assert_eq!(ids, [fast, slow]);
    assert_ne!(parent.info()["status"], "closed");
}

#[test]
fn stale_archive_refuses_a_replacement_before_child_preflight() {
    let fixture = Fixture::new();
    let id = new_id();
    let original = fixture.session("parent", &id, None);
    let incarnation = original.info()["incarnation"].clone();
    fixture.manager.archive(&id, "client", true).unwrap();
    fixture.manager.delete(&id).unwrap();

    let parent = fixture.session("parent", &id, None);
    hold(&fixture.script("held"));
    fixture
        .script("parent")
        .reply(spawn(&fixture.root, &[("held", "")]));
    parent.submit("client", input("delegate")).unwrap();
    let child = child_of(&parent, "held");
    wait(|| {
        fixture
            .manager
            .get(&child)
            .is_ok_and(|child| child.info()["status"] == "running")
    });
    let child = fixture.manager.get(&child).unwrap();
    let turn = child.info()["turn"].clone();
    assert_ne!(parent.info()["incarnation"], incarnation);

    let request = serde_json::from_value(json!({"expected_incarnation": incarnation})).unwrap();
    let error = fixture
        .manager
        .archive_with(&id, "client", request)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::ArchiveIncarnationMismatch);
    assert!(error.children.is_none());
    assert_ne!(parent.info()["status"], "closed");
    assert_eq!(child.info()["status"], "running");
    assert_eq!(child.info()["turn"], turn);
}

#[test]
fn parent_cascade_archive_stops_owned_children() {
    let fixture = Fixture::new();
    let (parent, fast, slow) = waiting_parent(&fixture, |_, _| json!({}));
    let id = id_of(&parent);
    let observed = parent.info();
    let mut body = json!({
        "expected_turn": observed["turn"],
        "expected_incarnation": "previous-life",
        "stop_children": {"incarnation": observed["incarnation"], "children": [fast, slow]},
    });
    let archive = |body| {
        fixture
            .manager
            .archive_with(&id, "client", serde_json::from_value(body).unwrap())
    };
    assert_eq!(
        archive(body.clone()).unwrap_err().code,
        ErrorCode::ArchiveIncarnationMismatch
    );
    for child in [&fast, &slow] {
        assert_eq!(
            fixture.manager.get(child).unwrap().info()["status"],
            "running"
        );
    }
    body["expected_incarnation"] = observed["incarnation"].clone();
    archive(body).unwrap();
    assert_eq!(parent.info()["status"], "closed");
    for child in [fast, slow] {
        assert_eq!(
            fixture.manager.get(&child).unwrap().info()["status"],
            "idle"
        );
    }
}

#[test]
fn parent_cascade_interrupt_accepts_a_distinct_opt_in() {
    let fixture = Fixture::new();
    let (parent, fast, slow) = waiting_parent(&fixture, |_, _| json!({}));
    let observed = parent.info();
    let command = json!({
        "type": "turn.interrupt", "expect": {"turn": observed["turn"]},
        "stop_children": {"incarnation": observed["incarnation"], "children": [&fast, &slow]},
    });
    let ev_protocol::command::Command::Interrupt(interrupt) =
        serde_json::from_value(command).unwrap()
    else {
        panic!("expected interrupt command");
    };
    parent
        .interrupt_with_children(
            "client",
            Some(&interrupt.expect.unwrap().turn),
            &interrupt.stop_children.unwrap(),
        )
        .unwrap();
    for child in [fast, slow] {
        assert_eq!(
            fixture.manager.get(&child).unwrap().info()["status"],
            "idle"
        );
    }
    fixture
        .manager
        .archive(&id_of(&parent), "client", true)
        .unwrap();
}

#[test]
fn parent_cascade_refuses_a_new_child_without_cancelling_any_turn() {
    let fixture = Fixture::new();
    let (parent, fast, slow) = waiting_parent(&fixture, |_, _| json!({}));
    let observed = parent.info();
    let request = serde_json::from_value(json!({
        "expected_turn": observed["turn"],
        "stop_children": {"incarnation": observed["incarnation"], "children": [fast]},
    }))
    .unwrap();
    let error = fixture
        .manager
        .archive_with(&id_of(&parent), "client", request)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::ChildBlockers);
    assert!(error.children.unwrap().iter().any(|child| child.id == slow));
    assert_eq!(parent.info()["turn"], observed["turn"]);
    wait(|| fixture.script("fast").requests().len() == 1);
    assert_eq!(
        fixture.manager.get(&fast).unwrap().info()["status"],
        "running"
    );
}

#[test]
fn parent_cascade_accepts_a_child_that_finished_after_confirmation() {
    let fixture = Fixture::new();
    let (parent, fast, slow) = waiting_parent(&fixture, |_, _| json!({}));
    let incarnation = text(&parent.info(), "incarnation").to_owned();
    parent.interrupt("client", "").unwrap();
    idle_after_turns(&parent, 1);
    wait(|| fixture.script("slow").requests().len() == 1);
    assert_eq!(
        fixture.manager.get(&slow).unwrap().info()["status"],
        "running"
    );
    release(&fixture.script("fast"));
    wait(|| recorded(&parent, finished(&fast)).is_some());
    wait(|| parent.info()["status"] == "idle");
    let request = serde_json::from_value(json!({
        "expected_turn": "",
        "stop_children": {"incarnation": incarnation, "children": [fast, slow]},
    }))
    .unwrap();
    fixture
        .manager
        .archive_with(&id_of(&parent), "client", request)
        .unwrap();
    assert_eq!(
        fixture.manager.get(&fast).unwrap().info()["ended"]["status"],
        "done"
    );
    assert_eq!(
        fixture.manager.get(&slow).unwrap().info()["ended"]["status"],
        "interrupted"
    );
}

#[test]
fn parent_cascade_explains_manual_stop_for_a_legacy_journal() {
    let fixture = Fixture::new();
    let id = new_id();
    let parent = fixture.session("waiter", &id, None);
    let mut events = parent.events();
    events[0]["session"]
        .as_object_mut()
        .unwrap()
        .remove("incarnation")
        .unwrap();
    drop(parent);
    wait(|| fixture.manager.unload_idle(Duration::ZERO).contains(&id));
    let lines = events
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(fixture.manager.path(&id), format!("{lines}\n")).unwrap();
    let parent = fixture.manager.get(&id).unwrap();
    let child = child_of(&parent, "worker");
    hold(&fixture.script("worker"));
    fixture
        .script("waiter")
        .reply(spawn(&fixture.root, &[("worker", "")]));
    parent.submit("client", input("delegate")).unwrap();
    idle_after_turns(&parent, 1);
    wait(|| fixture.script("worker").requests().len() == 1);
    let error = fixture.manager.archive(&id, "client", true).unwrap_err();
    assert_eq!(error.children.unwrap()[0].id, child);
    assert!(parent.info().get("incarnation").is_none());
    let pinned = ev_protocol::ArchiveRequest {
        expected_incarnation: Some("selected-life".into()),
        ..ev_protocol::ArchiveRequest::default()
    };
    assert_eq!(
        fixture
            .manager
            .archive_with(&id, "client", pinned)
            .unwrap_err()
            .code,
        ErrorCode::ArchiveIncarnationMismatch
    );
    let confirmation = ev_protocol::StopChildren {
        incarnation: String::new(),
        children: vec![child.clone()],
    };
    let error = parent
        .interrupt_with_children("client", Some(""), &confirmation)
        .unwrap_err();
    assert!(
        error
            .message
            .contains("stop each child through its immediate parent"),
        "{error}"
    );
    let archive = ev_protocol::ArchiveRequest {
        keep_workspace: true,
        expected_turn: Some(String::new()),
        stop_children: Some(confirmation),
        ..ev_protocol::ArchiveRequest::default()
    };
    assert_eq!(
        fixture
            .manager
            .archive_with(&id, "client", archive)
            .unwrap_err(),
        error
    );
    assert_eq!(parent.info()["status"], "idle");
    assert_eq!(
        fixture.manager.get(&child).unwrap().info()["status"],
        "running"
    );
}

/// Let the held children finish, and their parent settle.
fn settle(fixture: &Fixture, parent: &Session) {
    release(&fixture.script("fast"));
    release(&fixture.script("slow"));
    wait(|| {
        text(&parent.info(), "status") == "idle"
            && lock(&parent.inner)
                .state
                .view
                .delegations()
                .iter()
                .all(|d| d.delivered)
    });
}

/// The wait returned for `finished`, after it ended and while `running`
/// had not.
fn assert_named(parent: &Session, finished_child: &str, running: &str) {
    wait(|| recorded(parent, answered("wait")).is_some());
    let result = result_of(parent, "wait");
    assert_eq!(result["failed"], false, "{result}");
    assert_eq!(result["facts"]["subagent"]["child"], finished_child);
    assert_eq!(result["facts"]["subagent"]["status"], "done");
    let said = text(&result, "text");
    assert!(
        said.contains(&format!("subagent {finished_child}: ")) && said.contains("status done"),
        "{said}"
    );
    assert!(
        said.contains("awaited subagents still running: 1"),
        "{said}"
    );
    assert!(!said.contains(running), "{said}");
    let returned = recorded(parent, answered("wait")).unwrap();
    assert!(recorded(parent, finished(finished_child)).unwrap() < returned);
    assert!(recorded(parent, finished(running)).is_none_or(|at| at > returned));
    // the result follows at the boundary the wait gave way to.
    wait(|| {
        recorded(parent, |e| e["message"]["delegation"] == finished_child)
            .is_some_and(|at| at > returned)
    });
}

#[test]
fn a_wait_reports_running_children_at_its_deadline() {
    let fixture = Fixture::new();
    let (parent, _, _) = waiting_parent(&fixture, |_, _| json!({}));
    let cap = std::time::Duration::from_millis(10);
    let started = std::time::Instant::now();
    let result = parent.wait_for_children(&[0, 1], &AtomicBool::new(false), cap);
    assert!(started.elapsed() >= cap);
    assert!(
        !result.failed
            && result
                .text
                .contains("no awaited subagent has finished; still running: 2"),
        "{}",
        result.text
    );
    settle(&fixture, &parent);
}

#[test]
fn a_wait_on_two_children_returns_when_the_first_finishes_and_names_it() {
    let fixture = Fixture::new();
    let (parent, fast, slow) =
        waiting_parent(&fixture, |fast, slow| json!({"sessions":[fast, slow]}));
    release(&fixture.script("fast"));
    assert_named(&parent, &fast, &slow);
    settle(&fixture, &parent);
}

#[test]
fn a_wait_that_names_no_session_covers_every_owned_child() {
    let fixture = Fixture::new();
    let (parent, fast, slow) = waiting_parent(&fixture, |_, _| json!({}));
    release(&fixture.script("slow"));
    assert_named(&parent, &slow, &fast);
    settle(&fixture, &parent);
}

#[test]
fn session_and_sessions_name_the_awaited_children_together() {
    let fixture = Fixture::new();
    let (parent, fast, slow) = waiting_parent(
        &fixture,
        |fast, slow| json!({"session":fast,"sessions":[slow]}),
    );
    release(&fixture.script("slow"));
    assert_named(&parent, &slow, &fast);
    settle(&fixture, &parent);
}

const YIELDED: &str = "no awaited subagent has finished; still running: 2";

/// The call was answered while no child had finished. An input that
/// lands before the call runs is answered by the turn, not by the wait,
/// so only the mail test, which has no such path, reads the answer.
fn assert_yielded(parent: &Session, fast: &str, slow: &str) {
    wait(|| recorded(parent, answered("wait")).is_some());
    let returned = recorded(parent, answered("wait")).unwrap();
    for child in [fast, slow] {
        assert!(recorded(parent, finished(child)).is_none_or(|at| at > returned));
    }
}

#[test]
fn steering_ends_a_wait_on_several_children() {
    let fixture = Fixture::new();
    let (parent, fast, slow) =
        waiting_parent(&fixture, |fast, slow| json!({"sessions":[fast, slow]}));
    parent
        .submit("client", steer("look at this first"))
        .unwrap();
    assert_yielded(&parent, &fast, &slow);
    settle(&fixture, &parent);
}

#[test]
fn mail_ends_a_wait_on_every_owned_child() {
    let fixture = Fixture::new();
    let (parent, fast, slow) = waiting_parent(&fixture, |_, _| json!({}));
    fixture
        .manager
        .receive_mail(&mail(&new_id(), "k", &id_of(&parent), "news"))
        .unwrap();
    assert_yielded(&parent, &fast, &slow);
    let result = result_of(&parent, "wait");
    assert_eq!(text(&result, "text"), YIELDED);
    assert_eq!(result["failed"], false, "{result}");
    assert_eq!(result["facts"], Value::Null, "{result}");
    settle(&fixture, &parent);
    assert_eq!(lock(&parent.inner).state.pending_mail().count(), 0);
}

#[test]
fn a_wait_yields_to_a_cancel_and_to_queued_steering() {
    let fixture = Fixture::new();
    let parent = fixture.session("idle", &new_id(), None);
    let one = id_of(&fixture.child(&parent, "one", "one"));
    let two = id_of(&fixture.child(&parent, "two", "two"));
    let wait_on_both = ToolCall {
        id: "wait".into(),
        name: "subagent".into(),
        arguments: json!({"sessions":[one, two]}),
    };
    // whichever comes first, the wait or what ends it, the answer is one.
    let cancel = AtomicBool::new(false);
    let result = thread::scope(|scope| {
        let waiter = scope.spawn(|| parent.subagent(&wait_on_both, &cancel));
        cancel.store(true, Ordering::Release);
        waiter.join().unwrap()
    });
    assert_eq!(result.text, YIELDED);
    let result = thread::scope(|scope| {
        let waiter = scope.spawn(|| parent.subagent(&wait_on_both, &AtomicBool::new(false)));
        // queued with no turn to take it, as it is while a turn's tool runs.
        parent
            .append(
                &mut lock(&parent.inner),
                "input",
                "input",
                json!(steer("look at this first")),
                AppendClass::Normal,
            )
            .unwrap();
        waiter.join().unwrap()
    });
    assert_eq!(result.text, YIELDED);
    assert!(!result.failed);
}

#[test]
fn an_interrupt_ends_a_wait_on_several_children() {
    let fixture = Fixture::new();
    let (parent, fast, slow) =
        waiting_parent(&fixture, |fast, slow| json!({"sessions":[fast, slow]}));
    parent.interrupt("client", "").unwrap();
    assert_yielded(&parent, &fast, &slow);
    wait(|| {
        kinds(&parent, "turn.end")
            .first()
            .is_some_and(|e| e["turn_end"]["status"] == "interrupted")
    });
    // an interrupt pauses the delegations until the next input.
    parent.submit("client", input("go on")).unwrap();
    settle(&fixture, &parent);
}

#[test]
fn a_child_that_finished_before_the_wait_returns_at_once() {
    let fixture = Fixture::new();
    let parent = fixture.session("idle", &new_id(), None);
    // no turn is open, so nothing delivers the result meanwhile.
    let nothing = delegate(&parent, "none", json!({}));
    assert!(!nothing.failed);
    assert_eq!(nothing.text, "no awaited subagent has a result to deliver");
    let early = id_of(&fixture.child(&parent, "early", "early"));
    let late = id_of(&fixture.child(&parent, "late", "late"));
    {
        let mut owner = lock(&parent.inner);
        parent
            .append(
                &mut owner,
                "delegation",
                "delegation",
                json!({"action":"update","child":early,"status":"done","text":"report"}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    let started = Instant::now();
    for arguments in [json!({"sessions":[late, early]}), json!({})] {
        let result = delegate(&parent, "wait", arguments);
        assert_eq!(
            result.text,
            format!(
                "subagent {early}: results are delivered automatically at a safe turn boundary; status done\nawaited subagents still running: 1"
            )
        );
    }
    // a wait on one child reads as it did before waits took several.
    assert_eq!(
        delegate(&parent, "wait", json!({"session":early})).text,
        format!(
            "subagent {early}: results are delivered automatically at a safe turn boundary; status done"
        )
    );
    // each wait would otherwise last up to a minute.
    assert!(started.elapsed() < Duration::from_secs(5));
    for (arguments, error) in [
        (
            json!({"sessions":[early, "stranger"]}),
            "session is not an owned delegation",
        ),
        (
            json!({"sessions":early}),
            "sessions must be a list of session ids",
        ),
        (
            json!({"sessions":[7]}),
            "sessions must be a list of session ids",
        ),
        (
            json!({"task":"work","sessions":[early]}),
            "task and session are mutually exclusive",
        ),
        (
            json!({"action":"stop","sessions":[early]}),
            "action=stop with one session",
        ),
        // a launch that lost its task is not a wait on every child.
        (json!({"model":"late"}), "subagent needs a task"),
    ] {
        let result = delegate(&parent, "bad", arguments.clone());
        assert!(result.failed, "{arguments}");
        assert!(result.text.contains(error), "{arguments}: {}", result.text);
    }
}

#[test]
fn the_tool_schema_adds_sessions_and_keeps_session_optional() {
    let parameters = crate::delegation::subagent_spec().parameters;
    assert_eq!(
        parameters["properties"]["session"],
        json!({"type":"string"})
    );
    assert_eq!(parameters["properties"]["sessions"]["type"], "array");
    assert_eq!(
        parameters["properties"]["sessions"]["items"],
        json!({"type":"string"})
    );
    // an older prompt that sends only `session` stays valid.
    assert_eq!(parameters["required"], Value::Null);
}

#[test]
fn a_wait_left_open_by_a_restart_says_how_to_wait_again() {
    let fixture = Fixture::new();
    let parent = fixture.session("restarted", &new_id(), None);
    let id = id_of(&parent);
    let child = id_of(&fixture.child(&parent, "child", "child"));
    {
        let mut owner = lock(&parent.inner);
        let mut append = |kind: &str, field: &str, value: Value| {
            parent
                .append(&mut owner, kind, field, value, AppendClass::Normal)
                .unwrap();
        };
        append("turn.start", "turn_start", json!({"id":"turn"}));
        append(
            "message",
            "message",
            json!({"role":"assistant","tool_calls":[
                {"id":"all","name":"subagent","arguments":{}},
                {"id":"one","name":"subagent","arguments":{"session":child}},
            ]}),
        );
    }
    fixture.manager.shutdown().unwrap();
    drop(parent);
    let manager = Manager::open(config(&fixture.root, fixture.router.clone())).unwrap();
    let parent = manager.get(&id).unwrap();
    assert_eq!(
        text(&result_of(&parent, "all"), "text"),
        "the turn was interrupted before a result was recorded; its subagents may still run; call subagent without a task to wait for them"
    );
    assert_eq!(
        text(&result_of(&parent, "one"), "text"),
        format!(
            "the turn was interrupted before a result was recorded; subagent {child} may still run; call subagent with the same session to wait for it"
        )
    );
    manager.shutdown().unwrap();
}

#[test]
fn children_of_a_read_only_session_are_read_only_here_and_on_another_machine() {
    let directory = std::env::temp_dir().join(format!("ev-read-only-children-{}", new_id()));
    fs::create_dir(&directory).unwrap();
    let router = Arc::new(Router::default());
    let machines = Arc::new(Machines::default());
    let open = |name: &'static str| {
        let root = directory.join(name);
        fs::create_dir(&root).unwrap();
        let mut config = config(&root, router.clone());
        config.machine = Some(Arc::new(move || name.into()));
        config.remote_children = Some(machines.clone());
        let manager = Manager::open(config).unwrap();
        lock(&machines.0).insert(name.into(), manager.clone());
        manager
    };
    let near = open("near");
    let far = open("far");
    let script = |model: &str| lock(&router.0).entry(model.into()).or_default().clone();
    let parent = near
        .create(
            &new_id(),
            directory.to_str().unwrap(),
            vec![],
            Settings {
                provider: "test".into(),
                model: "reviewer".into(),
                permissions: "read-only".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    // a task cannot ask for more: the tool takes no permissions.
    let start = |model: &str, machine: &str| ToolCall {
        id: model.into(),
        name: "subagent".into(),
        arguments: json!({"task":"write the file","cwd":directory,"provider":"test","model":model,"machine":machine,"permissions":"full-access"}),
    };
    script("reviewer").reply(Message {
        role: "assistant".into(),
        tool_calls: vec![start("remote", "far"), start("local", "")],
        ..Message::default()
    });
    for model in ["remote", "local"] {
        script(model).reply(call(
            "write",
            "shell",
            json!({"action":"run","command":format!("touch written-by-{model}")}),
        ));
    }
    parent.submit("client", input("delegate")).unwrap();
    wait(|| {
        let owner = lock(&parent.inner);
        let delegations = owner.state.view.delegations();
        delegations.len() == 2 && delegations.iter().all(|d| d.delivered)
    });
    for delegation in lock(&parent.inner).state.view.delegations() {
        assert_eq!(delegation.permissions, "read-only");
    }
    for (model, manager) in [("remote", &far), ("local", &near)] {
        let child = manager.get(&child_of(&parent, model)).unwrap();
        let events = child.events();
        assert_eq!(
            events[0]["session"]["settings"]["permissions"], "read-only",
            "{model}"
        );
        let refused = result_of(&child, "write");
        assert_eq!(refused["failed"], true, "{model}: {refused}");
        assert!(text(&refused, "text").contains("read-only"), "{refused}");
        assert!(!events.iter().any(|e| text(e, "type") == "approval"));
        assert!(!directory.join(format!("written-by-{model}")).exists());
    }
    lock(&machines.0).clear();
    far.shutdown().unwrap();
    near.shutdown().unwrap();
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn a_wait_names_a_remote_child_that_finishes_first() {
    let directory = std::env::temp_dir().join(format!("ev-remote-wait-{}", new_id()));
    fs::create_dir(&directory).unwrap();
    let router = Arc::new(Router::default());
    let machines = Arc::new(Machines::default());
    let open = |name: &'static str| {
        let root = directory.join(name);
        fs::create_dir(&root).unwrap();
        let mut config = config(&root, router.clone());
        config.machine = Some(Arc::new(move || name.into()));
        config.remote_children = Some(machines.clone());
        let manager = Manager::open(config).unwrap();
        lock(&machines.0).insert(name.into(), manager.clone());
        manager
    };
    let near = open("near");
    let far = open("far");
    let script = |model: &str| lock(&router.0).entry(model.into()).or_default().clone();
    let parent = near
        .create(
            &new_id(),
            directory.to_str().unwrap(),
            vec![],
            Settings {
                provider: "test".into(),
                model: "waiter".into(),
                permissions: "full-access".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    let (remote, local) = (child_of(&parent, "remote"), child_of(&parent, "local"));
    hold(&script("remote"));
    hold(&script("local"));
    let report = huge_report();
    script("remote").reply(Message {
        role: "assistant".into(),
        text: report.clone(),
        ..Message::default()
    });
    script("waiter").reply(spawn(&directory, &[("remote", "far"), ("local", "")]));
    script("waiter").reply(call(
        "wait",
        "subagent",
        json!({"sessions":[local, remote]}),
    ));
    parent.submit("client", input("delegate and wait")).unwrap();
    wait(|| recorded(&parent, |e| e["message"]["tool_calls"][0]["id"] == "wait").is_some());
    release(&script("remote"));
    assert_named(&parent, &remote, &local);
    assert_eq!(
        result_of(&parent, "wait")["facts"]["subagent"]["child"],
        remote
    );
    let delivery = recorded(&parent, |e| e["message"]["delegation"] == remote).unwrap();
    assert_eq!(
        text(&parent.events()[delivery]["message"], "text"),
        format!(
            "Subagent {remote} on far (done):\n{}",
            lock(&parent.inner).state.view.delegations()[0].text
        )
    );
    // the parent stored the report with its middle left out, so the handle
    // reads the child's journal on its machine.
    assert!(!text(&parent.events()[delivery]["message"], "text").contains("finding 2500: é\n"));
    assert_eq!(recovered(&parent, &remote), report);
    // with the machine out of reach, the copy stored here answers, and
    // the page says what it is.
    let far_manager = lock(&machines.0).remove("far").unwrap();
    let page = native(
        &parent,
        "session_read",
        json!({"session":remote,"report":true}),
    );
    let page: Value = serde_json::from_str(&page.text).unwrap();
    let stored = lock(&parent.inner).state.view.delegations()[0].text.clone();
    assert_eq!(page["total_bytes"], stored.len());
    assert!(stored.starts_with(text(&page, "text")));
    assert!(
        text(&page, "note").starts_with("this is the copy stored with this session"),
        "{page}"
    );
    lock(&machines.0).insert("far".into(), far_manager);
    release(&script("local"));
    wait(|| {
        text(&parent.info(), "status") == "idle"
            && lock(&parent.inner)
                .state
                .view
                .delegations()
                .iter()
                .all(|d| d.delivered)
    });
    lock(&machines.0).clear();
    far.shutdown().unwrap();
    near.shutdown().unwrap();
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn the_handle_of_a_clipped_report_reads_the_rest_in_bounded_pages() {
    let fixture = Fixture::new();
    let report = long_report();
    let (parent, child) = delivered_parent(&fixture, "long", &report);
    assert_eq!(recovered(&parent, &child), report);
    let read = |arguments: Value| native(&parent, "session_read", arguments);
    // a page starts and ends between characters, and is bounded: byte 12
    // is inside the first two-byte character.
    let page: Value =
        serde_json::from_str(&read(json!({"session":child,"report":true,"after":12})).text)
            .unwrap();
    assert_eq!(page["offset"], 11);
    assert_eq!(text(&page, "text"), &report[11..15425]);
    assert_eq!(page["next_after"], 15425);
    // past the end there is nothing more.
    let page: Value = serde_json::from_str(
        &read(json!({"session":child,"report":true,"after":report.len() + 9})).text,
    )
    .unwrap();
    assert_eq!(page["text"], "");
    assert_eq!(page["has_more"], false);
    // only the session that started a child holds its report.
    let stranger = read(json!({"session":id_of(&parent),"report":true}));
    assert!(stranger.failed);
    assert!(stranger.text.contains("session is not an owned delegation"));
}

#[test]
fn a_report_over_the_stored_cap_is_read_whole_from_the_childs_journal() {
    let fixture = Fixture::new();
    let report = huge_report();
    let (parent, child) = delivered_parent(&fixture, "huge", &report);
    // the parent stored the report with its middle left out.
    let stored = lock(&parent.inner).state.view.delegations()[0].text.clone();
    assert!(stored.len() <= 64 << 10 && stored.len() < report.len());
    assert!(!stored.contains("finding 2500: é\n"));
    assert_eq!(recovered(&parent, &child), report);
}

#[test]
fn a_page_of_a_report_is_bounded_as_the_tool_returns_it() {
    let fixture = Fixture::new();
    let parent = fixture.session("idle", &new_id(), None);
    let child = id_of(&fixture.child(&parent, "child", "child"));
    // an escape character is six bytes of JSON; a quote and a line end two.
    let report = "\u{1b}".repeat(20_000) + &"\"\n".repeat(10_000) + "é";
    parent
        .append(
            &mut lock(&parent.inner),
            "delegation",
            "delegation",
            json!({"action":"update","child":child,"status":"done","text":report}),
            AppendClass::Normal,
        )
        .unwrap();
    let mut read = String::new();
    loop {
        let page = native(
            &parent,
            "session_read",
            json!({"session":child,"report":true,"after":read.len()}),
        );
        assert!(!page.failed, "{}", page.text);
        // the bound holds for the page as the model receives it.
        assert!(page.text.len() <= 20 << 10, "{}", page.text.len());
        let page: Value = serde_json::from_str(&page.text).unwrap();
        assert_eq!(page["offset"], read.len());
        read.push_str(text(&page, "text"));
        assert_eq!(page["next_after"], read.len());
        if page["has_more"] != true {
            break;
        }
    }
    assert_eq!(read, report);
}

#[test]
fn a_report_over_the_bound_reaches_the_parent_clipped_with_its_handle() {
    let fixture = Fixture::new();
    let parent = fixture.session("reader", &new_id(), None);
    let (long, short) = (child_of(&parent, "long"), child_of(&parent, "short"));
    // 10001 bytes; the bound of 8192 falls inside a two-byte character.
    let report = format!("a{}", "é".repeat(5000));
    for (model, text) in [("long", report.as_str()), ("short", "short report")] {
        fixture.script(model).reply(Message {
            role: "assistant".into(),
            text: text.into(),
            ..Message::default()
        });
    }
    fixture
        .script("reader")
        .reply(spawn(&fixture.root, &[("long", ""), ("short", "")]));
    parent.submit("client", input("delegate")).unwrap();
    wait(|| {
        let owner = lock(&parent.inner);
        let delegations = owner.state.view.delegations();
        delegations.len() == 2 && delegations.iter().all(|d| d.delivered)
    });
    wait(|| text(&parent.info(), "status") == "idle");
    let delivered = |child: &str| {
        let at = recorded(&parent, |e| e["message"]["delegation"] == child).unwrap();
        text(&parent.events()[at]["message"], "text").to_owned()
    };
    let clipped = format!(
        "Subagent {long} on this machine (done):\na{}\n\n[report clipped: 8191 of 10001 bytes delivered; the full report is the final answer of session {long}: read the rest with session_read, report true, after 8191]",
        "é".repeat(4095)
    );
    // the journal delivers the whole report: a client built before the
    // clip checks a delivery against the stored result byte for byte.
    assert_eq!(
        delivered(&long),
        format!("Subagent {long} on this machine (done):\n{report}")
    );
    // a report within the bound is delivered as it always was.
    assert_eq!(
        delivered(&short),
        format!("Subagent {short} on this machine (done):\nshort report")
    );
    // the model reads the clipped report, never the whole one.
    let requests = fixture.script("reader").requests();
    let read: Vec<_> = requests
        .iter()
        .flat_map(|r| &r.messages)
        .map(|m| m.text.as_str())
        .collect();
    assert!(read.contains(&clipped.as_str()));
    assert!(read.iter().all(|text| !text.contains(&report)));
    // the parent's record of the result and the child's journal, which the
    // handle names, both keep the whole report.
    let stored = lock(&parent.inner).state.view.delegations()[0].text.clone();
    assert_eq!(stored, report);
    let child = fixture.manager.get(&long).unwrap();
    assert!(
        child
            .events()
            .iter()
            .any(|e| e["message"]["role"] == "assistant" && e["message"]["text"] == report)
    );
    // a reload folds the whole delivery into the same clipped message.
    let id = id_of(&parent);
    fixture.manager.shutdown().unwrap();
    drop((parent, child));
    let manager = Manager::open(config(&fixture.root, fixture.router.clone())).unwrap();
    let reloaded = manager.get(&id).unwrap();
    let read = lock(&reloaded.inner).state.messages();
    assert!(read.iter().any(|m| m.text == clipped));
    assert!(read.iter().all(|m| !m.text.contains(&report)));
    manager.shutdown().unwrap();
}

/// The task a child started with `work`, owning questions A and B and
/// leaving E alone, receives.
const SCOPED_TASK: &str = "work

You own these items: answer each one, or say why not.
- question A
- question B
Leave these alone:
- question E
Begin your report with one line per owned item: the item exactly as given above, then done, partial, or not done, and a few words.";

#[test]
fn a_scoped_task_reaches_a_child_here_and_on_another_machine_alike() {
    let directory = std::env::temp_dir().join(format!("ev-scoped-task-{}", new_id()));
    fs::create_dir(&directory).unwrap();
    let router = Arc::new(Router::default());
    let machines = Arc::new(Machines::default());
    let open = |name: &'static str| {
        let root = directory.join(name);
        fs::create_dir(&root).unwrap();
        let mut config = config(&root, router.clone());
        config.machine = Some(Arc::new(move || name.into()));
        config.remote_children = Some(machines.clone());
        let manager = Manager::open(config).unwrap();
        lock(&machines.0).insert(name.into(), manager.clone());
        manager
    };
    let near = open("near");
    let far = open("far");
    let script = |model: &str| lock(&router.0).entry(model.into()).or_default().clone();
    let parent = near
        .create(
            &new_id(),
            directory.to_str().unwrap(),
            vec![],
            Settings {
                provider: "test".into(),
                model: "lead".into(),
                permissions: "full-access".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    let mut reply = spawn(
        &directory,
        &[("remote", "far"), ("local", ""), ("plain", "")],
    );
    for start in &mut reply.tool_calls[..2] {
        start.arguments["owns"] = json!(["question A", " question B "]);
        start.arguments["excludes"] = json!(["question E"]);
    }
    script("lead").reply(reply);
    for (model, report) in [
        ("remote", "question A: done, it holds"),
        ("local", "question A: done\nquestion B: not done, no time"),
        ("plain", "done"),
    ] {
        script(model).reply(Message {
            role: "assistant".into(),
            text: report.into(),
            ..Message::default()
        });
    }
    parent.submit("client", input("delegate")).unwrap();
    wait(|| {
        let owner = lock(&parent.inner);
        let delegations = owner.state.view.delegations();
        delegations.len() == 3 && delegations.iter().all(|d| d.delivered)
    });
    let read = lock(&parent.inner).state.messages();
    let events = parent.events();
    let skipped = "\n\n[owned items the report does not mention: \"question B\"]";
    for (model, manager, task, added) in [
        ("remote", &far, SCOPED_TASK, skipped),
        ("local", &near, SCOPED_TASK, ""),
        ("plain", &near, "work", ""),
    ] {
        let child = child_of(&parent, model);
        let received = &kinds(&manager.get(&child).unwrap(), "input")[0]["input"];
        assert_eq!(text(received, "text"), task, "{model}");
        let journal = events
            .iter()
            .find(|e| e["message"]["delegation"] == child)
            .map(|e| text(&e["message"], "text"))
            .unwrap();
        let model_copy = read
            .iter()
            .find(|m| m.text.starts_with(&format!("Subagent {child} ")));
        assert_eq!(
            model_copy.unwrap().text,
            format!("{journal}{added}"),
            "{model}"
        );
        // a start that owns nothing records the intent it always did.
        let intent = events.iter().find(|e| e["delegation"]["child"] == child);
        let owns = intent.unwrap()["delegation"].get("owns").cloned();
        assert_eq!(owns.is_none(), model == "plain", "{model}");
    }
    lock(&machines.0).clear();
    far.shutdown().unwrap();
    near.shutdown().unwrap();
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn a_scope_needs_a_new_task_and_short_one_line_items() {
    let fixture = Fixture::new();
    let parent = fixture.session("idle", &new_id(), None);
    let child = id_of(&fixture.child(&parent, "child", "child"));
    let many: Vec<String> = (0..17).map(|n| format!("question {n}")).collect();
    let scope = "a list of at most 16 one-line items of 1 to 200 bytes";
    for (arguments, error) in [
        (
            json!({"session":child,"owns":["A"]}),
            "owns and excludes require a new task",
        ),
        (
            json!({"excludes":["A"]}),
            "owns and excludes require a new task",
        ),
        (
            json!({"action":"models","owns":["A"]}),
            "owns and excludes require a new task",
        ),
        (json!({"task":"work","owns":"A"}), scope),
        (json!({"task":"work","owns":[7]}), scope),
        (json!({"task":"work","owns":["  "]}), scope),
        (json!({"task":"work","excludes":["two\nlines"]}), scope),
        (json!({"task":"work","owns":["x".repeat(201)]}), scope),
        (json!({"task":"work","excludes":many}), scope),
    ] {
        let result = delegate(&parent, "bad", arguments.clone());
        assert!(result.failed, "{arguments}");
        assert!(result.text.contains(error), "{arguments}: {}", result.text);
    }
    // nothing was started.
    assert_eq!(lock(&parent.inner).state.view.delegations().len(), 1);
    // an empty list names nothing, and an item is measured trimmed. the
    // child is finished first, so the wait returns at once.
    parent
        .append(
            &mut lock(&parent.inner),
            "delegation",
            "delegation",
            json!({"action":"update","child":child,"status":"done","text":"report"}),
            AppendClass::Normal,
        )
        .unwrap();
    let early = delegate(
        &parent,
        "early",
        json!({"session":child,"owns":[],"excludes":null}),
    );
    assert!(!early.failed, "{}", early.text);
    let padded = format!(" {} ", "x".repeat(200));
    let start = delegate(&parent, "padded", json!({"task":"work","owns":[padded]}));
    assert!(!start.failed, "{}", start.text);
    assert_eq!(
        lock(&parent.inner).state.view.delegations()[1].owns,
        ["x".repeat(200)]
    );
}

#[test]
fn the_tool_schema_adds_owns_and_excludes() {
    let spec = crate::delegation::subagent_spec();
    for key in ["owns", "excludes"] {
        let list = &spec.parameters["properties"][key];
        assert_eq!(list["type"], "array", "{key}");
        assert_eq!(list["maxItems"], 16, "{key}");
        assert_eq!(
            list["items"],
            json!({"type":"string","minLength":1,"maxLength":200}),
            "{key}"
        );
        assert!(spec.description.contains(key), "{}", spec.description);
    }
    assert_eq!(spec.parameters["required"], Value::Null);
}
