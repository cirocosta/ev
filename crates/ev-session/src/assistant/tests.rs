use super::*;
use crate::Config;
use crate::journal::AppendClass;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

const SERVER: &str = "00000000000000000000000000000001";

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
        permissions: "ask".into(),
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
        fixture.manager.archive(&id, "desk", false, true),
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
    fixture
        .manager
        .archive(&first.id(), "desk", false, false)
        .unwrap();
    fixture.manager.delete(&first.id()).unwrap();
    assert!(Arc::ptr_eq(&second, &get(&fixture.manager, CHAPTER_BYTES)));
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
                let limit = manager.last_chapter().unwrap().unwrap().chapter;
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
