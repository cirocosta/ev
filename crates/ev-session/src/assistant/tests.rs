use super::*;
use crate::Config;
use crate::journal::AppendClass;
use crate::tests::schedules::creation;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

const SERVER: &str = "00000000000000000000000000000001";

mod named;

struct Fixture {
    root: PathBuf,
    manager: Manager,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.manager.shutdown();
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn open(root: &std::path::Path) -> Manager {
    let mut config = Config::new(root.join("sessions"));
    config.user_home = root.join("user");
    config.config_directory = root.join("config");
    config.provider = Arc::new(ev_provider::Factory {
        home: config.config_directory.clone(),
        codex_home: root.join("codex"),
        version: "test".into(),
        environment: BTreeMap::new(),
    });
    fs::create_dir_all(&config.config_directory).unwrap();
    Manager::open(config).unwrap()
}

fn fixture() -> Fixture {
    let root = std::env::temp_dir().join(format!("ev-assistant-{}", crate::new_id()));
    fs::create_dir(&root).unwrap();
    let manager = open(&root);
    Fixture { root, manager }
}

#[allow(clippy::unnecessary_wraps)] // what the manager asks for settings with
fn settings() -> Result<Settings> {
    Ok(Settings {
        provider: "codex".into(),
        model: "test-model".into(),
        ..Settings::default()
    })
}

fn get(manager: &Manager, limit: u64) -> Arc<Session> {
    manager
        .assistant_within(SERVER, "desk", Vec::new(), settings, limit)
        .unwrap()
}

fn record(session: &Session, kind: &str, key: &str, payload: Value) {
    session
        .append(
            &mut lock(&session.inner),
            kind,
            key,
            payload,
            AppendClass::Normal,
        )
        .unwrap();
}

#[test]
fn current_chapter_selection_does_not_create_and_stale_selection_cannot_grant() {
    let fixture = fixture();
    assert!(
        fixture
            .manager
            .current_assistant_chapter()
            .unwrap()
            .is_none()
    );
    let first = get(&fixture.manager, CHAPTER_BYTES);
    let selected = fixture
        .manager
        .current_assistant_chapter()
        .unwrap()
        .unwrap();
    assert_eq!(selected.id(), first.id());
    let incarnation = lock(&selected.inner)
        .state
        .view
        .session
        .incarnation
        .clone()
        .unwrap();
    let second = get(&fixture.manager, 1);
    assert_ne!(first.id(), second.id());
    assert_eq!(
        fixture
            .manager
            .current_assistant_chapter()
            .unwrap()
            .unwrap()
            .id(),
        second.id()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fixture.root, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let store = ev_store::interval::Store::open(fixture.root.join("stale.json"));
    assert!(
        selected
            .create_granted_interval(
                &store,
                creation(&selected.id(), &incarnation, 0, 60, "hello", 120),
                0
            )
            .is_err()
    );
    assert!(store.read().unwrap().is_none());
}

#[test]
fn granted_interval_requires_the_open_exact_assistant_chapter() {
    let fixture = fixture();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fixture.root, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let first = get(&fixture.manager, CHAPTER_BYTES);
    let incarnation = lock(&first.inner)
        .state
        .view
        .session
        .incarnation
        .clone()
        .unwrap();
    let store = ev_store::interval::Store::open(fixture.root.join("schedule.json"));
    let create = |session: &Session, incarnation: &str| {
        session.create_granted_interval(
            &store,
            creation(&session.id(), incarnation, 0, 60, "hello", 120),
            0,
        )
    };
    assert!(create(&first, &crate::new_id()).is_err());
    assert!(store.read().unwrap().is_none());
    {
        let mut owner = lock(&first.inner);
        owner.closing = true;
    }
    assert!(create(&first, &incarnation).is_err());
    lock(&first.inner).closing = false;
    assert!(create(&first, &incarnation).is_ok());
    assert!(store.read().unwrap().is_some());
    let closed_store = ev_store::interval::Store::open(fixture.root.join("closed.json"));
    let second = get(&fixture.manager, 1);
    assert_ne!(first.id(), second.id());
    assert!(
        first
            .create_granted_interval(
                &closed_store,
                creation(&first.id(), &incarnation, 0, 60, "hello", 120),
                0
            )
            .is_err()
    );
    assert!(closed_store.read().unwrap().is_none());
}

#[test]
#[allow(clippy::too_many_lines)] // one restart, told for each case
fn interval_rollover_reconciles_the_exact_old_binding_after_restart() {
    for case in ["idle", "unadmitted", "admitted", "mismatched", "torn"] {
        let fixture = fixture();
        let schedule_dir = fixture.root.join("schedules");
        ev_store::fs::private_dir(&schedule_dir).unwrap();
        let old = get(&fixture.manager, CHAPTER_BYTES);
        let old_id = old.id();
        let incarnation = text(&old.info(), "incarnation").to_owned();
        let store = ev_store::interval::Store::open(schedule_dir.join("rollover.json"));
        old.create_granted_interval(
            &store,
            creation(&old.id(), &incarnation, 10, 60, "check progress", 120),
            0,
        )
        .unwrap();
        if case != "idle" {
            let granted = store.read().unwrap().unwrap();
            let (binding, _) = store
                .bind_granted(
                    &granted,
                    10,
                    crate::new_id(),
                    old_id.clone(),
                    incarnation.clone(),
                )
                .unwrap();
            if matches!(case, "admitted" | "mismatched") {
                let mut value = json!(crate::interval_admission::bound_input(&binding));
                if case == "mismatched" {
                    value["text"] = json!("different payload");
                }
                record(&old, "input", "input", value);
                record(
                    &old,
                    "discard",
                    "discard",
                    json!({"input":binding.input_id,"reason":"fixture"}),
                );
            }
        }
        let before = store.read().unwrap().unwrap();
        let middle = get(&fixture.manager, 1);
        let successor = get(&fixture.manager, 1);
        assert_ne!(middle.id(), successor.id());
        assert!(old.is_closed());
        assert!(middle.is_closed());
        let target_id = successor.id();
        let target_incarnation = text(&successor.info(), "incarnation").to_owned();
        let old_log = fixture.manager.path(&old_id);
        fixture.manager.shutdown().unwrap();
        if case == "torn" {
            use std::io::Write as _;
            fs::OpenOptions::new()
                .append(true)
                .open(old_log)
                .unwrap()
                .write_all(b"{\"seq\":")
                .unwrap();
        }
        let reopened = open(&fixture.root);
        assert_eq!(reopened.loaded_infos().len(), 0);
        let result = reopened.tick_schedule(&store, 10);
        let after = store.read().unwrap().unwrap();
        if matches!(case, "mismatched" | "torn") {
            assert!(result.is_err(), "{case}");
            assert_eq!(after, before, "{case}");
        } else {
            assert_ne!(
                result.unwrap(),
                crate::interval_runner::Tick::Retire,
                "{case}"
            );
            assert_eq!(
                after.active_target(10),
                Some((target_id.as_str(), target_incarnation.as_str(), 1))
            );
            assert!(after.bound.is_none());
            assert_eq!(after.budget.admitted, u32::from(case == "admitted"));
            assert!(
                store
                    .creation_replay(&creation(
                        &old_id,
                        &incarnation,
                        10,
                        60,
                        "check progress",
                        120
                    ))
                    .unwrap()
            );
            if case == "admitted" {
                assert_eq!(after.history.len(), 1);
                assert_eq!(after.history[0].session, old_id);
                assert_eq!(
                    reopened.interval_history(&after.history)[0]["delivery"],
                    "discarded"
                );
                assert!(after.interval.pending().is_none());
            } else {
                assert_eq!(after.history.len(), 0);
                let (bound, _) = store
                    .bind_granted(&after, 10, crate::new_id(), target_id, target_incarnation)
                    .unwrap();
                assert_eq!(bound.occurrence.due, 10);
                assert_ne!(
                    Some(&bound.input_id),
                    before.bound.as_ref().map(|old| &old.input_id)
                );
            }
        }
        assert!(
            reopened.loaded(&old_id).is_none(),
            "must not load historical chapter"
        );
        reopened.shutdown().unwrap();
    }
}

#[test]
fn a_binding_in_an_unloaded_open_chapter_is_settled() {
    for paused in [false, true] {
        let fixture = fixture();
        let schedule_dir = fixture.root.join("schedules");
        ev_store::fs::private_dir(&schedule_dir).unwrap();
        let chapter = get(&fixture.manager, CHAPTER_BYTES);
        let incarnation = text(&chapter.info(), "incarnation").to_owned();
        let store = ev_store::interval::Store::open(schedule_dir.join("stuck.json"));
        chapter
            .create_granted_interval(
                &store,
                creation(&chapter.id(), &incarnation, 10, 60, "hello", 120),
                0,
            )
            .unwrap();
        let granted = store.read().unwrap().unwrap();
        store
            .bind_granted(&granted, 10, crate::new_id(), chapter.id(), incarnation)
            .unwrap();
        let bound = store.read().unwrap().unwrap();
        if paused {
            store.set_paused(&bound, 1, true, 0).unwrap();
        } else {
            store.revoke(&bound).unwrap();
        }
        fixture.manager.shutdown().unwrap();
        let reopened = open(&fixture.root);
        let tick = reopened.tick_schedule(&store, 10).unwrap();
        let after = store.read().unwrap().unwrap();
        assert!(after.bound.is_none(), "{paused}");
        assert_eq!(after.history.len(), 0);
        assert_eq!(
            tick == crate::interval_runner::Tick::Retire,
            !paused,
            "{tick:?}"
        );
        reopened.shutdown().unwrap();
    }
}

#[test]
fn a_bound_run_survives_a_restart_and_a_cancel_counts_it_once() {
    for cancelled in [false, true] {
        let fixture = fixture();
        let schedule_dir = fixture.root.join("schedules");
        ev_store::fs::private_dir(&schedule_dir).unwrap();
        let chapter = get(&fixture.manager, CHAPTER_BYTES);
        let incarnation = text(&chapter.info(), "incarnation").to_owned();
        let store = ev_store::interval::Store::open(schedule_dir.join("kept.json"));
        chapter
            .create_granted_interval(
                &store,
                creation(&chapter.id(), &incarnation, 10, 60, "hello", 120),
                0,
            )
            .unwrap();
        let granted = store.read().unwrap().unwrap();
        let (binding, _) = store
            .bind_granted(&granted, 10, crate::new_id(), chapter.id(), incarnation)
            .unwrap();
        // the input reached the journal and the server stopped before saying so.
        record(
            &chapter,
            "input",
            "input",
            json!(crate::interval_admission::bound_input(&binding)),
        );
        record(
            &chapter,
            "discard",
            "discard",
            json!({"input":binding.input_id,"reason":"fixture"}),
        );
        if cancelled {
            let bound = store.read().unwrap().unwrap();
            store.revoke(&bound).unwrap();
        }
        fixture.manager.shutdown().unwrap();
        let reopened = open(&fixture.root);
        for _ in 0..2 {
            reopened.tick_schedule(&store, 10).unwrap();
        }
        let after = store.read().unwrap().unwrap();
        assert!(after.bound.is_none(), "{cancelled}");
        assert_eq!(after.budget.admitted, 1);
        assert_eq!(after.history.len(), 1);
        assert_eq!(after.history[0].input_id, binding.input_id);
        reopened.shutdown().unwrap();
    }
}

#[test]
fn everyone_who_asks_gets_one_conversation_and_each_server_has_its_own() {
    let fixture = fixture();
    let first = get(&fixture.manager, CHAPTER_BYTES);
    let info = first.info();
    assert_eq!(info["assistant"], json!({"chapter":1}));
    assert_eq!(info["title"], "Assistant");
    assert_eq!(info["general"], true);
    assert_ne!(chapter_id(SERVER, 1), chapter_id(&"2".repeat(32), 1));

    // a second client, a provider that no longer resolves, and a restart
    let again = fixture
        .manager
        .assistant(SERVER, "phone", Vec::new(), || {
            Err(SessionError::invalid("no provider"))
        })
        .unwrap();
    assert!(Arc::ptr_eq(&first, &again));
    drop((first, again));
    fixture.manager.shutdown().unwrap();
    let manager = open(&fixture.root);
    assert_eq!(get(&manager, CHAPTER_BYTES).info()["id"], info["id"]);
    manager.shutdown().unwrap();
}

#[test]
fn it_cannot_be_closed_archived_or_deleted() {
    let fixture = fixture();
    let session = get(&fixture.manager, CHAPTER_BYTES);
    session.claim("desk").unwrap();
    let id = session.id();
    for refused in [
        session.close("desk"),
        fixture.manager.archive(&id, "desk", false),
    ] {
        let error = refused.unwrap_err();
        assert_eq!(error.reason, Some("assistant"), "{error}");
    }
    assert!(fixture.manager.delete(&id).is_err());
    assert!(!session.is_closed());
}

#[test]
fn a_full_chapter_gives_way_to_the_next_once_it_is_idle() {
    let fixture = fixture();
    let first = get(&fixture.manager, CHAPTER_BYTES);
    first.claim("phone").unwrap();
    first
        .set_meta(
            "phone",
            ev_protocol::MetaChange {
                title: Some("Dot".into()),
                ..Default::default()
            },
        )
        .unwrap();
    // work in progress keeps its chapter, however large.
    record(
        &first,
        "input",
        "input",
        json!({"id":"a".repeat(32),"text":"hello","mode":"queue"}),
    );
    assert_eq!(first.info()["title"], "Assistant", "not its first message");
    record(&first, "turn.start", "turn_start", json!({"id":"t1"}));
    assert!(Arc::ptr_eq(&first, &get(&fixture.manager, 1)));
    record(
        &first,
        "turn.end",
        "turn_end",
        json!({"id":"t1","status":"interrupted"}),
    );

    // nor does it end under a message that still waits.
    assert!(Arc::ptr_eq(&first, &get(&fixture.manager, 1)));
    first.discard("phone", &"a".repeat(32)).unwrap();

    let second = get(&fixture.manager, 1);
    assert!(first.is_closed());
    let info = second.info();
    assert_eq!(
        info["assistant"],
        json!({"chapter":2,"previous":first.id(),"title":"Dot"})
    );
    assert_eq!(info["title"], "Dot");
    assert_eq!(info["cwd"], first.info()["cwd"], "its folder goes on");
    assert_eq!(info["model"], "test-model");
    assert!(Arc::ptr_eq(&second, &get(&fixture.manager, CHAPTER_BYTES)));

    // a name taken away stays away.
    second.claim("phone").unwrap();
    let unnamed = ev_protocol::MetaChange {
        title: Some(String::new()),
        ..Default::default()
    };
    second.set_meta("phone", unnamed).unwrap();
    assert_eq!(second.info()["title"], "Assistant");
    let third = get(&fixture.manager, 1);
    assert_eq!(third.info()["title"], "Assistant");
    assert!(third.info()["assistant"].get("title").is_none());
    let second = third;

    // an ended chapter is an ordinary closed session: it can go, and the
    // conversation still goes on from the last one.
    fixture.manager.archive(&first.id(), "desk", false).unwrap();
    fixture.manager.delete(&first.id()).unwrap();
    assert!(Arc::ptr_eq(&second, &get(&fixture.manager, CHAPTER_BYTES)));
}

#[test]
fn background_shells_survive_rollover_and_remain_controllable() {
    let fixture = fixture();
    let first = get(&fixture.manager, CHAPTER_BYTES);
    let shell = |session: &Arc<Session>, arguments| {
        let result = session.toolset().execute(
            &ev_protocol::model::ToolCall {
                id: "call".into(),
                name: "shell".into(),
                arguments,
            },
            &false.into(),
        );
        assert!(!result.failed, "{}", result.text);
        serde_json::from_str::<Value>(&result.text).unwrap()
    };
    let launch = json!({"command":"echo ready; exec sleep 60","yield_ms":0});
    assert_eq!(shell(&first, launch.clone())["id"], "sh1");
    lock(&first.inner).journal.size = crate::journal::ASSISTANT_BYTES;
    let second = get(&fixture.manager, CHAPTER_BYTES);
    assert!(first.is_closed());
    assert_eq!(first.running_shells(), 1);
    assert_eq!(shell(&second, launch)["id"], "sh1");
    let third = get(&fixture.manager, 1);
    let list = shell(&third, json!({"action":"list"}));
    assert_eq!(list.as_array().unwrap().len(), 2);
    for (id, owner) in [("1:sh1", &first), ("2:sh1", &second)] {
        assert!(list.as_array().unwrap().iter().any(|s| s["id"] == id));
        assert_eq!(
            shell(&third, json!({"action":"poll","id":id,"yield_ms":0}))["id"],
            id
        );
        shell(&third, json!({"action":"stop","id":id}));
        crate::tests::wait(|| owner.running_shells() == 0);
        assert!(
            lock(&owner.inner).state.view.shell_processes["sh1"]
                .end
                .is_some()
        );
    }
    drop(first);
    drop(second);
    assert_eq!(
        fixture.manager.unload_idle(std::time::Duration::ZERO).len(),
        2
    );
}

#[test]
fn a_question_that_waits_keeps_its_chapter_only_so_long() {
    let fixture = fixture();
    let first = get(&fixture.manager, CHAPTER_BYTES);
    first.claim("phone").unwrap();
    record(&first, "turn.start", "turn_start", json!({"id":"t1"}));
    let call = ev_protocol::model::ToolCall {
        id: "question-call".into(),
        name: "ask_async".into(),
        arguments: json!({"questions":[{"question":"Who is the audience?"}]}),
    };
    first
        .record(json!({"role":"assistant","tool_calls":[call]}))
        .unwrap();
    let posted = first.ask_async(&call, &false.into()).unwrap();
    first
        .record(json!({"role":"tool","tool_call_id":call.id,"text":posted.text}))
        .unwrap();
    let ended = json!({"id":"t1","status":"interrupted"});
    record(&first, "turn.end", "turn_end", ended);
    let waiting = || {
        let owner = lock(&first.inner);
        owner.state.view.outstanding_questions().count()
    };
    assert_eq!(waiting(), 1);

    // the chapter is over its limit, but its card can still be answered.
    assert!(Arc::ptr_eq(&first, &get(&fixture.manager, 1)));
    assert_eq!(waiting(), 1);

    // a card that nobody answers gives way before the journal is full.
    let filler = "x".repeat(1 << 20);
    while lock(&first.inner).journal.size <= CARD_BYTES {
        record(&first, "status", "status", json!({"text":filler}));
    }
    let second = get(&fixture.manager, 1);
    assert_eq!(second.info()["assistant"]["chapter"], 2);
    assert!(first.is_closed());
    assert_eq!(waiting(), 0);
}

type Interruption = Box<dyn FnOnce(&Session)>;

thread_local! {
    static BEFORE_THE_CLOSE: std::cell::RefCell<Option<Interruption>> =
        const { std::cell::RefCell::new(None) };
}

/// Runs what a test does between the check of a chapter and its end.
pub(super) fn before_the_close(session: &Session) {
    if let Some(run) = BEFORE_THE_CLOSE.with(|run| run.borrow_mut().take()) {
        run(session);
    }
}

#[test]
fn a_message_that_comes_as_a_chapter_ends_keeps_it_open() {
    let fixture = fixture();
    let first = get(&fixture.manager, CHAPTER_BYTES);
    BEFORE_THE_CLOSE.with(|run| {
        *run.borrow_mut() = Some(Box::new(|session| {
            record(
                session,
                "input",
                "input",
                json!({"id":"a".repeat(32),"text":"hello","mode":"queue"}),
            );
        }));
    });
    assert!(Arc::ptr_eq(&first, &get(&fixture.manager, 1)));
    assert!(!first.is_closed());
    assert_eq!(lock(&first.inner).state.queue().len(), 1);
}

#[test]
fn clients_that_ask_together_get_the_same_next_chapter() {
    let fixture = fixture();
    let first = get(&fixture.manager, CHAPTER_BYTES);
    first.claim("phone").unwrap();
    let named = ev_protocol::MetaChange {
        title: Some("Dot".into()),
        ..Default::default()
    };
    first.set_meta("phone", named).unwrap();
    let start = std::sync::Barrier::new(6);
    let ids = std::thread::scope(|scope| {
        let ask = |client: String| {
            let (manager, start) = (&fixture.manager, &start);
            scope.spawn(move || {
                start.wait();
                // a chapter is over the limit once and never again.
                let limit = manager
                    .last_chapter(&AssistantId::Default)
                    .unwrap()
                    .unwrap()
                    .chapter;
                let limit = if limit == 1 { 1 } else { CHAPTER_BYTES };
                manager
                    .assistant_within(SERVER, &client, Vec::new(), settings, limit)
                    .map(|session| session.id())
            })
        };
        let asked: Vec<_> = (0..6).map(|n| ask(format!("client{n}"))).collect();
        asked
            .into_iter()
            .map(|asked| asked.join().unwrap())
            .collect::<Result<Vec<_>>>()
    })
    .unwrap();
    assert!(ids.contains(&chapter_id(SERVER, 2)), "{ids:?}");
    assert_eq!(
        fixture.manager.get(&chapter_id(SERVER, 2)).unwrap().info()["title"],
        "Dot"
    );
}

#[test]
fn it_reads_changed_instructions_when_it_loads_again() {
    let fixture = fixture();
    let agents = fixture.root.join("config/AGENTS.md");
    fs::write(&agents, "say yes").unwrap();
    let id = get(&fixture.manager, CHAPTER_BYTES).id();
    let instructions = |manager: &Manager| {
        let session = manager.get(&id).unwrap();
        let owner = lock(&session.inner);
        text(&owner.state.session, "instructions").to_owned()
    };
    assert!(instructions(&fixture.manager).contains("say yes"));
    fs::write(&agents, "say no").unwrap();
    fixture.manager.shutdown().unwrap();
    let manager = open(&fixture.root);
    assert!(instructions(&manager).contains("say no"));
    manager.shutdown().unwrap();
}

#[test]
fn a_short_follow_up_has_the_previous_exchange_even_after_restart() {
    use ev_protocol::authority::ReplayTarget;
    let fixture = fixture();
    let first = get(&fixture.manager, CHAPTER_BYTES);
    let input = "a".repeat(32);
    record(
        &first,
        "input",
        "input",
        json!({"id":input,"text":"which color?","mode":"queue"}),
    );
    record(&first, "turn.start", "turn_start", json!({"id":"t1"}));
    record(
        &first,
        "message",
        "message",
        json!({"input":input,"role":"user","text":"which color?"}),
    );
    for message in [
        json!({"role":"assistant","phase":"commentary","text":"checking"}),
        json!({"role":"assistant","interrupted":true,"text":"unfinished"}),
        json!({"role":"assistant","text":"running","tool_calls":[
            {"id":"c1","name":"shell","arguments":{"command":"cat colors.txt"}}
        ]}),
        json!({"role":"tool","tool_call_id":"c1","text":"output"}),
    ] {
        record(&first, "message", "message", message);
    }
    record(
        &first,
        "message",
        "message",
        json!({"role":"assistant","text":"blue"}),
    );
    record(
        &first,
        "turn.end",
        "turn_end",
        json!({"id":"t1","status":"done"}),
    );
    let second = get(&fixture.manager, 1);
    let candidates = |manager: &Manager| {
        let (_, lines) = manager.closed_assistant_chat(&first.id()).unwrap().unwrap();
        let texts = lines
            .iter()
            .map(|line| crate::journal::decode(line)["message"]["text"].take())
            .collect::<Vec<_>>();
        assert_eq!(texts, ["which color?", "blue"]);
    };
    candidates(&fixture.manager);
    let check = |session: &Arc<Session>| {
        let (request, count) = session.request_without_tools(ReplayTarget::Text);
        assert_eq!(count, 0);
        assert_eq!(
            request
                .messages
                .iter()
                .map(|m| (m.role.as_str(), m.text.as_str()))
                .collect::<Vec<_>>(),
            [("user", "which color?"), ("assistant", "blue")]
        );
    };
    check(&second);
    // An idle rollover can happen before any new input is recorded.
    let third = get(&fixture.manager, 1);
    assert_ne!(second.id(), third.id());
    check(&third);
    fixture.manager.shutdown().unwrap();
    let restarted = open(&fixture.root);
    let session = get(&restarted, CHAPTER_BYTES);
    candidates(&restarted);
    check(&session);
    record(
        &session,
        "compact",
        "compact",
        json!({"start":0,"summary":"the color was blue"}),
    );
    let (request, count) = session.request_without_tools(ReplayTarget::Text);
    assert_eq!(count, 0);
    assert_eq!(request.messages.len(), 1);
    assert!(request.messages[0].text.contains("the color was blue"));
    restarted.shutdown().unwrap();
}

#[test]
fn an_active_assistant_has_room_to_finish_across_the_ordinary_limit() {
    let fixture = fixture();
    let first = get(&fixture.manager, CHAPTER_BYTES);
    record(&first, "turn.start", "turn_start", json!({"id":"t1"}));
    let owner = lock(&first.inner);
    let journal = &owner.journal;
    assert!(
        journal
            .check_capacity_after(
                crate::journal::MAX_LOG_BYTES - journal.size,
                1,
                AppendClass::Normal
            )
            .is_ok()
    );
}

#[cfg(feature = "perf")]
#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_assistant_history() {
    use crate::perf::{self, Mix, Timer};
    use std::time::Duration;

    perf::header("assistant history: previous exchange before the first model request");
    for (case, rounds) in [("many turns", 25), ("one long turn", 5000)] {
        let root = perf::scratch("assistant-history");
        let manager = open(&root);
        let first = get(&manager, CHAPTER_BYTES);
        let previous = first.id();
        let header = lock(&first.inner).journal.lines()[0].clone();
        let current = get(&manager, 1).id();
        manager.shutdown().unwrap();
        drop(first);
        drop(manager);

        let mut records = perf::journal_with_rounds(&previous, "/work", 10_000, Mix::Real, rounds);
        records[0] = crate::journal::decode(&header);
        let question =
            records.iter().rev().find(|r| r["type"] == "input").unwrap()["input"]["text"]
                .as_str()
                .unwrap()
                .to_owned();
        let answer = records[records.len() - 2]["message"]["text"]
            .as_str()
            .unwrap()
            .to_owned();
        records.push(json!({
            "seq": records.len() + 1, "type": "close", "time": "2026-10-31T12:00:00Z"
        }));
        let bytes = perf::encode(&records);
        let size = bytes.len() as u64;
        println!("-- {case}: {} records, {size} bytes", records.len());
        perf::write(&root.join("sessions"), &previous, &bytes);
        drop(records);
        drop(bytes);

        for loaded in [false, true] {
            let samples = perf::repeat(1, 5, Duration::from_secs(2), || {
                let manager = open(&root);
                let session = manager.get(&current).unwrap();
                let description = lock(&session.inner).state.session.clone();
                let _previous = loaded.then(|| manager.get(&previous).unwrap());
                let timer = Timer::start();
                let chat = session.previous_exchange(&description).unwrap();
                let sample = timer.stop();
                assert_eq!(chat.len() == 2, rounds == 5000);
                assert_eq!(chat[chat.len() - 2].text, question);
                assert_eq!(chat[chat.len() - 1].text, answer);
                manager.shutdown().unwrap();
                sample
            });
            let state = if loaded { "loaded" } else { "cold" };
            perf::report(
                "assistant.history",
                &format!("{case} {state}"),
                1,
                size,
                &samples,
            );
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn cold_readers_grant_headroom_only_to_assistant_journals() {
    use crate::journal::{ASSISTANT_BYTES, ENDING_HEADROOM, Journal, MAX_LOG_BYTES};
    use std::io::Write as _;
    let fixture = fixture();
    let path = fixture.root.join("probe.jsonl");
    for assistant in [false, true] {
        let mut event = json!({"seq":1, "type":"session", "session":{"id":crate::new_id()}});
        if assistant {
            event["session"]["assistant"] = json!({"chapter":1});
        }
        let mut file = fs::File::create(&path).unwrap();
        writeln!(file, "{event}").unwrap();
        file.set_len(MAX_LOG_BYTES + ENDING_HEADROOM + 1).unwrap();
        assert_eq!(Journal::reader_metadata(&path).is_ok(), assistant);
        file.set_len(ASSISTANT_BYTES + ENDING_HEADROOM + 1).unwrap();
        assert!(Journal::reader_metadata(&path).is_err());
    }
}
