use super::*;
use ev_protocol::model::{Message, ToolCall, Usage};
use ev_provider::{Error, Progress, Provider, Request, Response};
use std::{
    collections::VecDeque,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone)]
struct Script {
    replies: Arc<Mutex<VecDeque<Message>>>,
    requests: Arc<Mutex<Vec<Request>>>,
    release: Arc<AtomicBool>,
}
impl Script {
    fn new(messages: Vec<Message>) -> Self {
        Self {
            replies: Arc::new(Mutex::new(messages.into())),
            requests: Arc::default(),
            release: Arc::new(AtomicBool::new(true)),
        }
    }
}
impl Provider for Script {
    fn model(&self) -> &'static str {
        "test-model"
    }
    fn complete(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        _progress: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        lock(&self.requests).push(request.clone());
        while !self.release.load(Ordering::Acquire) {
            if cancel.load(Ordering::Acquire) {
                return Err(Error::Cancelled);
            }
            thread::sleep(Duration::from_millis(2));
        }
        Ok(Response {
            message: lock(&self.replies).pop_front().unwrap_or_else(|| Message {
                role: "assistant".into(),
                text: "done".into(),
                ..Message::default()
            }),
            usage: Usage {
                input_tokens: 3,
                output_tokens: 2,
                ..Default::default()
            },
            ..Response::default()
        })
    }
}
impl RuntimeFactory for Script {
    fn provider(&self, _settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(self.clone()))
    }
}
fn fixture(script: &Script) -> (PathBuf, Manager, Arc<Session>) {
    let root = std::env::temp_dir().join(format!("ev-session-test-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let mut config = Config::new(root.join("sessions"));
    config.runtime = Some(Arc::new(script.clone()));
    config.user_home = root.clone();
    config.config_directory = root.join("home");
    let manager = Manager::open(config).unwrap();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec!["PATH=/usr/bin:/bin".into()],
            Settings {
                provider: "test".into(),
                model: "test-model".into(),
                permissions: "full-access".into(),
                ..Settings::default()
            },
            None,
        )
        .unwrap();
    (root, manager, session)
}
fn input(text: &str) -> Input {
    Input {
        id: new_id(),
        text: text.into(),
        mode: "steer".into(),
        ..Input::default()
    }
}
fn wait(mut condition: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < until, "timed out waiting for session");
        thread::sleep(Duration::from_millis(5));
    }
}
fn done(session: &Session) {
    wait(|| {
        text(&session.info(), "status") == "idle"
            && session
                .events()
                .iter()
                .any(|e| text(e, "type") == "turn.end")
    });
}
#[test]
fn accepted_input_is_idempotent_and_observer_disconnect_does_not_cancel() {
    let script = Script::new(vec![]);
    script.release.store(false, Ordering::Release);
    let (root, manager, session) = fixture(&script);
    session.claim("client").unwrap();
    let input = input("hello");
    session.submit("client", input.clone()).unwrap();
    wait(|| !lock(&script.requests).is_empty());
    let subscription = session.subscribe(0, "").unwrap();
    assert_eq!(subscription.replay.len(), session.events().len());
    drop(subscription);
    session.claim("other").unwrap();
    session.submit("client", input.clone()).unwrap();
    assert_eq!(
        session
            .events()
            .iter()
            .filter(|e| text(e, "type") == "input")
            .count(),
        1
    );
    assert_eq!(
        session
            .submit("client", self::input("new"))
            .unwrap_err()
            .code,
        "not_controller"
    );
    script.release.store(true, Ordering::Release);
    done(&session);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn tool_effect_requires_durable_approval_before_execution() {
    let script = Script::new(vec![
        Message {
            role: "assistant".into(),
            tool_calls: vec![ToolCall {
                id: "write-one".into(),
                name: "write_file".into(),
                arguments: json!({"path":"created","content":"authorized"}),
            }],
            ..Default::default()
        },
        Message {
            role: "assistant".into(),
            text: "written".into(),
            ..Default::default()
        },
    ]);
    let (root, manager, session) = fixture(&script);
    {
        let mut owner = lock(&session.inner);
        owner.state.session["settings"]["permissions"] = json!("ask");
        owner.state.view.session.settings.permissions = "ask".into();
    }
    session.claim("client").unwrap();
    session.submit("client", input("write")).unwrap();
    wait(|| text(&session.info(), "status") == "approval");
    assert!(!root.join("created").exists());
    let approval = session.info()["approval"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    session
        .decide(
            "client",
            Decision {
                approval,
                approved: true,
                reason: String::new(),
            },
        )
        .unwrap();
    done(&session);
    assert_eq!(
        fs::read_to_string(root.join("created")).unwrap(),
        "authorized"
    );
    let events = session.events();
    let decision = events
        .iter()
        .position(|e| text(e, "type") == "decision")
        .unwrap();
    let result = events
        .iter()
        .position(|e| text(&e["message"], "tool_call_id") == "write-one")
        .unwrap();
    assert!(decision < result);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn restart_closes_unknown_tool_outcomes_and_discards_queued_input() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    {
        let mut owner = lock(&session.inner);
        session
            .append(&mut owner, "input", "input", json!(input("first")), false)
            .unwrap();
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"turn-one"}),
                false,
            )
            .unwrap();
        let queued = owner.state.queue[0].clone();
        session
            .append(
                &mut owner,
                "message",
                "message",
                json!({"role":"user","text":queued.text,"input":queued.id}),
                false,
            )
            .unwrap();
        session.append(&mut owner,"message","message",json!({"role":"assistant","tool_calls":[{"id":"shell-one","name":"shell","arguments":{"action":"run","command":"unknown"}}]}),false).unwrap();
        session
            .append(&mut owner, "input", "input", json!(input("queued")), false)
            .unwrap();
    }
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    let manager = Manager::open(Config::new(root.join("sessions"))).unwrap();
    let session = manager.get(&id).unwrap();
    let events = session.events();
    assert!(
        events
            .iter()
            .any(|e| text(&e["message"], "tool_call_id") == "shell-one"
                && text(&e["message"], "text").contains("outcome is unknown"))
    );
    assert!(
        events
            .iter()
            .any(|e| text(&e["turn_end"], "status") == "interrupted")
    );
    assert_eq!(text(&session.info(), "status"), "idle");
    assert_eq!(lock(&session.inner).state.queue.len(), 0);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn invalid_cursor_is_rejected_and_raw_future_payload_replays() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "future.contract",
                "future",
                json!({"nested":[1,{"retained":true}]}),
                false,
            )
            .unwrap();
    }
    assert!(session.subscribe(3, "").is_err());
    let subscription = session.subscribe(1, "").unwrap();
    assert_eq!(
        subscription.replay[0]["future"]["nested"][1]["retained"],
        true
    );
    drop(subscription);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn human_save_rejects_stale_version_and_records_context() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    fs::write(root.join("editable"), "before\n").unwrap();
    let original = read_file(root.to_str().unwrap(), "editable").unwrap();
    let mut save = original.clone();
    save["content"] = json!("after\n");
    let saved = session.save_file("editor", save.clone()).unwrap();
    assert_ne!(saved["version"], original["version"]);
    assert_eq!(
        session.save_file("editor", save).unwrap_err().code,
        "conflict"
    );
    assert!(
        session
            .events()
            .iter()
            .any(|e| text(e, "type") == "file.edit")
    );
    assert!(
        lock(&session.inner)
            .state
            .messages
            .iter()
            .any(|m| m.text.contains("native file editor"))
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

struct Auditor(Mutex<usize>);
impl GoalAuditor for Auditor {
    fn audit(
        &self,
        _events: &[Value],
        _goal: &ev_protocol::Goal,
        _cancel: &AtomicBool,
    ) -> Result<ev_protocol::Verdict> {
        let mut n = lock(&self.0);
        *n += 1;
        Ok(ev_protocol::Verdict {
            verdict: if *n == 1 { "not_done" } else { "verified" }.into(),
            reason: if *n == 1 {
                "A requested check remains"
            } else {
                "The requested check passed"
            }
            .into(),
            ..Default::default()
        })
    }
}
#[test]
fn working_goal_continues_only_after_independent_audit() {
    let script = Script::new(vec![]);
    let root = std::env::temp_dir().join(format!("ev-goal-test-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let mut config = Config::new(root.join("sessions"));
    config.runtime = Some(Arc::new(script.clone()));
    config.auditor = Some(Arc::new(Auditor(Mutex::new(0))));
    config.config_directory = root.join("home");
    config.user_home = root.clone();
    let manager = Manager::open(config).unwrap();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            Settings {
                provider: "test".into(),
                model: "test-model".into(),
                permissions: "full-access".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    session
        .goal(
            "client",
            json!({"action":"set","objective":"Run the requested check","budget":3}),
        )
        .unwrap();
    wait(|| session.info()["goal"]["status"] == "verified");
    assert_eq!(session.info()["goal"]["used"], 2);
    assert_eq!(lock(&script.requests).len(), 2);
    assert!(
        lock(&script.requests)[1]
            .messages
            .iter()
            .any(|m| m.text.contains("independent completion auditor"))
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn side_question_is_transient_and_discloses_running_call_outcome_unknown() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"main"}),
                false,
            )
            .unwrap();
        session.append(&mut owner,"message","message",json!({"role":"assistant","tool_calls":[{"id":"unfinished","name":"shell","arguments":{"action":"run","command":"unknown"}}]}),false).unwrap();
    }
    let before = session.events();
    let result = session.side_question("What was recorded?").unwrap();
    assert_eq!(result["text"], "done");
    assert_eq!(before, session.events());
    let requests = lock(&script.requests);
    assert_eq!(requests.last().unwrap().tools.len(), 0);
    assert!(
        requests
            .last()
            .unwrap()
            .messages
            .iter()
            .any(|m| m.role == "tool"
                && m.tool_call_id == "unfinished"
                && m.text.contains("outcome is not available"))
    );
    drop(requests);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn unloaded_listing_does_not_recover_or_acquire_writer_lock() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"unfinished"}),
                false,
            )
            .unwrap();
    }
    let before = fs::read(manager.path(&id)).unwrap();
    let observer = Manager::open(Config::new(root.join("sessions"))).unwrap();
    let summary = observer.describe(&id).unwrap();
    assert_eq!(summary["turn"], "unfinished");
    assert!(!summary.as_object().unwrap().contains_key("instructions"));
    assert_eq!(lock(&observer.sessions).len(), 0);
    assert_eq!(before, fs::read(manager.path(&id)).unwrap());
    assert_eq!(observer.list().unwrap().len(), 1);
    observer.shutdown().unwrap();
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
struct BranchFactory {
    parent: Script,
    child: Script,
}
impl RuntimeFactory for BranchFactory {
    fn provider(&self, settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(if settings.model == "child" {
            self.child.clone()
        } else {
            self.parent.clone()
        }))
    }
}
#[test]
fn child_intent_is_durable_results_are_delivered_and_children_cannot_nest() {
    let parent = Script::new(vec![
        Message {
            role: "assistant".into(),
            tool_calls: vec![ToolCall {
                id: "child-call".into(),
                name: "subagent".into(),
                arguments: json!({"task":"Check the fixture","provider":"test","model":"child"}),
            }],
            ..Default::default()
        },
        Message {
            role: "assistant".into(),
            text: "independent work finished".into(),
            ..Default::default()
        },
    ]);
    let child = Script::new(vec![Message {
        role: "assistant".into(),
        text: "child verified the fixture".into(),
        ..Default::default()
    }]);
    let root = std::env::temp_dir().join(format!("ev-delegation-test-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let mut config = Config::new(root.join("sessions"));
    config.runtime = Some(Arc::new(BranchFactory {
        parent: parent.clone(),
        child: child.clone(),
    }));
    config.config_directory = root.join("home");
    config.user_home = root.clone();
    let manager = Manager::open(config).unwrap();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            Settings {
                provider: "test".into(),
                model: "parent".into(),
                permissions: "full-access".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    session
        .submit("client", input("delegate this check"))
        .unwrap();
    wait(|| {
        let owner = lock(&session.inner);
        owner
            .state
            .view
            .delegations
            .first()
            .is_some_and(|d| d.delivered)
    });
    assert!(
        session
            .events()
            .iter()
            .any(|e| !text(&e["message"], "delegation").is_empty()
                && text(&e["message"], "text").contains("child verified the fixture"))
    );
    assert!(lock(&child.requests).iter().all(|r| {
        r.tools
            .iter()
            .all(|tool| tool.name != "subagent" && tool.name != "ask")
    }));
    let events = session.events();
    let intent = events
        .iter()
        .position(|e| text(&e["delegation"], "action") == "start")
        .unwrap();
    let result = events
        .iter()
        .position(|e| text(&e["message"], "tool_call_id") == "child-call")
        .unwrap();
    assert!(intent < result);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

struct RevisionAuditor {
    started: Arc<AtomicBool>,
    release: Arc<AtomicBool>,
}
impl GoalAuditor for RevisionAuditor {
    fn audit(
        &self,
        _events: &[Value],
        goal: &ev_protocol::Goal,
        _cancel: &AtomicBool,
    ) -> Result<ev_protocol::Verdict> {
        if goal.objective == "initial objective" {
            self.started.store(true, Ordering::Release);
            while !self.release.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(2));
            }
            Ok(ev_protocol::Verdict {
                verdict: "verified".into(),
                reason: "old objective completed".into(),
                ..Default::default()
            })
        } else {
            Ok(ev_protocol::Verdict {
                verdict: "uncertain".into(),
                reason: "new objective needs user context".into(),
                ..Default::default()
            })
        }
    }
}
#[test]
fn editing_goal_while_auditing_cannot_verify_the_new_objective() {
    let script = Script::new(vec![]);
    let root = std::env::temp_dir().join(format!("ev-goal-revision-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let started = Arc::new(AtomicBool::new(false));
    let release = Arc::new(AtomicBool::new(false));
    let mut config = Config::new(root.join("sessions"));
    config.runtime = Some(Arc::new(script));
    config.config_directory = root.join("home");
    config.user_home = root.clone();
    config.auditor = Some(Arc::new(RevisionAuditor {
        started: started.clone(),
        release: release.clone(),
    }));
    let manager = Manager::open(config).unwrap();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            Settings {
                provider: "test".into(),
                model: "test".into(),
                permissions: "full-access".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    session
        .goal(
            "client",
            json!({"action":"set","objective":"initial objective"}),
        )
        .unwrap();
    wait(|| started.load(Ordering::Acquire));
    session
        .goal(
            "client",
            json!({"action":"edit","objective":"revised objective"}),
        )
        .unwrap();
    release.store(true, Ordering::Release);
    wait(|| session.info()["goal"]["status"] == "paused");
    assert_eq!(session.info()["goal"]["objective"], "revised objective");
    assert!(
        !session
            .events()
            .iter()
            .any(|e| e["goal"]["verdict"]["verdict"] == "verified")
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn restart_pauses_goal_even_when_crash_precedes_first_input() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "goal",
                "goal",
                json!({"id":new_id(),"action":"set","objective":"unfinished","budget":3}),
                false,
            )
            .unwrap();
    }
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    let manager = Manager::open(Config::new(root.join("sessions"))).unwrap();
    assert_eq!(manager.get(&id).unwrap().info()["goal"]["status"], "paused");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[test]
fn native_question_schema_accepts_model_output_and_records_answer() {
    let script = Script::new(vec![
        Message {
            role: "assistant".into(),
            tool_calls: vec![ToolCall {
                id: "question-call".into(),
                name: "ask".into(),
                arguments: json!({"questions":[{"question":"Which scope?","options":[{"title":"small","description":"bounded change","recommended":true}]}]}),
            }],
            ..Default::default()
        },
        Message {
            role: "assistant".into(),
            text: "answered".into(),
            ..Default::default()
        },
    ]);
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("ask a question")).unwrap();
    wait(|| session.info()["status"] == "question");
    let question = session.info()["question"].clone();
    session
        .answer_raw(
            "client",
            json!({"question":question["id"],"answers":[{"text":"small","options":[]}]}),
        )
        .unwrap();
    done(&session);
    let requests = lock(&script.requests);
    let advertised = &requests[0]
        .tools
        .iter()
        .find(|t| t.name == "ask")
        .unwrap()
        .parameters;
    assert_eq!(
        advertised["properties"]["questions"]["items"]["required"][0],
        "question"
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
