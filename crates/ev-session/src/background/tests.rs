use super::*;
use crate::journal::AppendClass;
use crate::{Config, RuntimeFactory};
use ev_provider::{Error, Progress};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

#[derive(Clone)]
struct Script {
    requests: Arc<Mutex<Vec<Request>>>,
    replies: Arc<Mutex<VecDeque<model::Message>>>,
    release: Arc<AtomicBool>,
    disable: Option<Arc<AtomicBool>>,
}
impl Script {
    fn new() -> Self {
        Self {
            requests: Arc::default(),
            replies: Arc::default(),
            release: Arc::new(AtomicBool::new(true)),
            disable: None,
        }
    }
    fn reply(&self, text: &str) {
        lock(&self.replies).push_back(model::Message {
            role: "assistant".into(),
            text: text.into(),
            ..Default::default()
        });
    }
}
impl Provider for Script {
    fn model(&self) -> &'static str {
        "script"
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
        if let Some(disable) = &self.disable {
            disable.store(false, Ordering::Release);
        }
        Ok(Response {
            message: lock(&self.replies)
                .pop_front()
                .unwrap_or_else(|| model::Message {
                    role: "assistant".into(),
                    text: "done".into(),
                    ..Default::default()
                }),
            ..Default::default()
        })
    }
}
impl RuntimeFactory for Script {
    fn provider(&self, _settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(self.clone()))
    }
}
fn fixture(script: Script, budget: usize) -> (PathBuf, Arc<Manager>, Arc<Background>) {
    let root = std::env::temp_dir().join(format!("ev-background-test-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let mut config = Config::new(root.join("sessions"));
    config.config_directory = root.join("home");
    config.user_home = root.clone();
    config.runtime = Some(Arc::new(script));
    let manager = Arc::new(Manager::open(config).unwrap());
    let results = Arc::new(Store::new(root.join("results")));
    let background = Background::with_config(
        manager.clone(),
        results,
        BackgroundConfig {
            policy: Some(Arc::new(move |role| Ok((role != "decisions", budget)))),
            wait: Duration::ZERO,
            ..Default::default()
        },
    );
    (root, manager, background)
}
fn source_session(manager: &Manager, root: &Path) -> Arc<Session> {
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            Settings {
                provider: "test".into(),
                permissions: "full-access".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "input",
                "input",
                json!({"id":new_id(),"mode":"queue","text":"build a thing"}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    session
}
fn label_reply() -> String {
    json!({"label":{"title":"Build a thing","description":"Build the feature","summary":"Request accepted","briefing":"Work is pending","state":"working","next":"Implement"},"milestones":[]}).to_string()
}
fn cleanup(root: PathBuf, manager: Arc<Manager>, background: Arc<Background>) {
    background.shutdown().unwrap();
    manager.shutdown().unwrap();
    drop(background);
    drop(manager);
    fs::remove_dir_all(root).unwrap();
}

fn add_source(session: &Session) {
    let mut owner = lock(&session.inner);
    session
        .append(
            &mut owner,
            "input",
            "input",
            json!({"id":new_id(),"mode":"queue","text":"build a thing"}),
            AppendClass::Normal,
        )
        .unwrap();
}
fn general_project_session(manager: &Manager) -> Arc<Session> {
    let project = ev_protocol::WorkProject {
        id: new_id(),
        name: "work".into(),
        description: None,
        archived: false,
    };
    manager
        .work_projects()
        .unwrap()
        .put(project.clone(), None)
        .unwrap();
    let session = manager
        .create_general_in_project(
            &new_id(),
            vec![],
            Settings {
                provider: "test".into(),
                permissions: "full-access".into(),
                ..Default::default()
            },
            Some(&project.id),
        )
        .unwrap();
    assert!(lock(&session.inner).state.view.session.general);
    assert_eq!(
        lock(&session.inner)
            .state
            .view
            .session
            .project_id
            .as_deref(),
        Some(project.id.as_str())
    );
    add_source(&session);
    session
}
fn child_session(manager: &Manager, root: &Path) -> Arc<Session> {
    let parent = source_session(manager, root);
    let session = manager.create_raw(json!({"id":new_id(),"cwd":root,"settings":{"provider":"test","permissions":"full-access"},"parent":{"session":text(&parent.info(),"id"),"call":"delegate"}}), vec![]).unwrap();
    assert!(lock(&session.inner).state.view.session.parent.is_some());
    add_source(&session);
    session
}
#[test]
fn thinking_evidence_is_not_companion_public_or_model_context() {
    let (root, manager, background) = fixture(Script::new(), 20);
    let session = source_session(&manager, &root);
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"t"}),
                AppendClass::Normal,
            )
            .unwrap();
        session
            .append(
                &mut owner,
                "thinking",
                "thinking",
                json!({"op":"delta","turn":"t","segment":"s","delta":"PRIVATE_THINKING_SENTINEL"}),
                AppendClass::Normal,
            )
            .unwrap();
        session.append(&mut owner,"thinking","thinking",json!({"op":"end","turn":"t","segment":"s","duration_ms":10,"truncated":false,"interrupted":false}),AppendClass::Normal).unwrap();
        let batch = companion_batch(&owner).unwrap();
        assert!(
            !serde_json::to_string(&batch)
                .unwrap()
                .contains("PRIVATE_THINKING_SENTINEL")
        );
        assert!(batch.sources.iter().all(|s| s.kind != "thinking"));
        assert_eq!(
            owner.state.conversation("test", "test"),
            [] as [Arc<model::Message>; 0]
        );
        for event in owner.journal.records(0).filter(|e| e["type"] == "thinking") {
            assert!(crate::peers::public_record(&event, &[], 0).is_none());
        }
    }
    cleanup(root, manager, background);
}

#[test]
fn refresh_general_project_root_is_durable_and_idempotent() {
    let script = Script::new();
    script.reply(&label_reply());
    let (root, manager, background) = fixture(script.clone(), 10);
    let session = general_project_session(&manager);
    let id = text(&session.info(), "id").to_owned();
    let label = background
        .refresh_label(&id, &AtomicBool::new(false))
        .unwrap();
    assert_eq!(label["title"], "Build a thing");
    assert_eq!(
        background
            .refresh_label(&id, &AtomicBool::new(false))
            .unwrap(),
        label
    );
    assert_eq!(lock(&script.requests).len(), 1);
    let events = session.events();
    assert_eq!(
        events
            .iter()
            .filter(|e| text(e, "type") == "observation")
            .count(),
        1
    );
    let mut replay = AuthoritativeState::default();
    for event in events {
        replay.apply(&event).unwrap();
    }
    assert!(replay.view.session.general);
    assert_eq!(replay.view.label.unwrap().title, "Build a thing");
    cleanup(root, manager, background);
}
#[test]
fn refresh_refuses_children_and_companions_without_calling_a_provider() {
    let script = Script::new();
    let (root, manager, background) = fixture(script.clone(), 10);
    let child = child_session(&manager, &root);
    let parent = source_session(&manager, &root);
    let parent_id = text(&parent.info(), "id").to_owned();
    let companion = manager.create_raw(json!({"id":ev_protocol::companion_id(&parent_id),"cwd":root,"settings":{"provider":"test","permissions":"full-access"},"companion":{"root":parent_id}}), vec![]).unwrap();
    assert!(
        lock(&companion.inner)
            .state
            .view
            .session
            .companion
            .is_some()
    );
    for session in [child, companion] {
        let error = background
            .refresh_label(text(&session.info(), "id"), &AtomicBool::new(false))
            .unwrap_err();
        assert_eq!(error.code, crate::ErrorCode::Conflict, "{error}");
    }
    assert!(lock(&script.requests).is_empty());
    cleanup(root, manager, background);
}
#[test]
fn tick_labels_general_roots_but_skips_children() {
    let script = Script::new();
    script.reply(&label_reply());
    let (root, manager, background) = fixture(script.clone(), 10);
    let general = general_project_session(&manager);
    let child = child_session(&manager, &root);
    // the child's parent is a real ordinary root and is also eligible.
    script.reply(&label_reply());
    background.tick(&AtomicBool::new(false)).unwrap();
    assert_eq!(lock(&script.requests).len(), 2);
    assert!(lock(&general.inner).state.view.label.is_some());
    assert!(lock(&child.inner).state.view.label.is_none());
    cleanup(root, manager, background);
}
#[test]
fn refresh_rejects_closed_or_broken_sessions_without_calling_a_provider() {
    let script = Script::new();
    let (root, manager, background) = fixture(script.clone(), 10);
    let session = source_session(&manager, &root);
    let id = text(&session.info(), "id").to_owned();
    {
        let mut owner = lock(&session.inner);
        owner.state.closed = true;
    }
    assert_eq!(
        background
            .refresh_label(&id, &AtomicBool::new(false))
            .unwrap_err(),
        SessionError::closed()
    );
    {
        let mut owner = lock(&session.inner);
        owner.state.closed = false;
        owner.broken = Some(SessionError::unavailable("test storage failure"));
    }
    assert_eq!(
        background
            .refresh_label(&id, &AtomicBool::new(false))
            .unwrap_err(),
        SessionError::unavailable("test storage failure")
    );
    lock(&session.inner).broken = None;
    assert!(lock(&script.requests).is_empty());
    cleanup(root, manager, background);
}

#[test]
fn refresh_prompt_describes_session_for_archive_retrieval() {
    let script = Script::new();
    script.reply(&label_reply());
    let (root, manager, background) = fixture(script.clone(), 10);
    let session = source_session(&manager, &root);
    let id = text(&session.info(), "id").to_owned();
    background
        .refresh_label(&id, &AtomicBool::new(false))
        .unwrap();
    let requests = lock(&script.requests);
    let instructions = &requests.last().unwrap().instructions;
    for guidance in [
        "recognize and find it later in the archive",
        "lead with the concrete problem or goal and the work actually done",
        "distinctive supported decision, discovery, tradeoff, or approach",
        "Preserve useful search terms",
        "Describe the session as a whole",
        "Do not turn it into a progress report",
        "Do not invent interesting details or imply unfinished work was completed",
        "Keep live status and remaining steps in briefing, state, and next",
    ] {
        assert!(instructions.contains(guidance), "missing: {guidance}");
    }
    assert_eq!(requests.last().unwrap().tools.len(), 0);
    drop(requests);
    cleanup(root, manager, background);
}

#[test]
fn companion_is_tool_free_durable_and_does_not_regenerate_unchanged_sources() {
    let script = Script::new();
    script.reply(&label_reply());
    let (root, manager, background) = fixture(script.clone(), 10);
    let session = source_session(&manager, &root);
    let id = text(&session.info(), "id").to_owned();
    assert!(lock(&background.worker).is_none());
    let label = background.observe(&id, &AtomicBool::new(false)).unwrap();
    assert_eq!(label["through"], 2);
    let request = lock(&script.requests)[0].clone();
    assert_eq!(request.tools, [] as [model::ToolSpec; 0]);
    assert!(request.single_attempt);
    assert_ne!(request.session, id);
    let same = background.observe(&id, &AtomicBool::new(false)).unwrap();
    assert_eq!(same, label);
    assert_eq!(lock(&script.requests).len(), 1);
    assert_eq!(
        session
            .events()
            .iter()
            .filter(|event| text(event, "type") == "observation")
            .count(),
        1
    );
    assert!(
        manager
            .list()
            .unwrap()
            .iter()
            .all(|info| !info["companion"].is_object())
    );
    cleanup(root, manager, background);
}
#[test]
fn durable_pending_reply_publishes_after_restart_without_provider_or_budget() {
    let script = Script::new();
    let (root, manager, background) = fixture(script.clone(), 0);
    let session = source_session(&manager, &root);
    let id = text(&session.info(), "id").to_owned();
    let companion = background.companion(&id).unwrap();
    let observation = json!({"companion":ev_protocol::companion_id(&id),"exchange":"pending","base":0,"through":2,"label":{"title":"Ready","state":"working"},"milestones":[]});
    lock(&companion).append("companion.exchange","companion_exchange",json!({"input":"source batch","reply":{"role":"assistant","text":"recorded"},"usage":{},"observation":observation})).unwrap();
    drop(companion);
    background.shutdown().unwrap();
    let replacement = Background::with_config(
        manager.clone(),
        background.results.clone(),
        BackgroundConfig {
            policy: Some(Arc::new(|_| Ok((true, 0)))),
            ..Default::default()
        },
    );
    let label = replacement.observe(&id, &AtomicBool::new(false)).unwrap();
    assert_eq!(label["title"], "Ready");
    assert_eq!(lock(&script.requests).len(), 0);
    cleanup(root, manager, replacement);
}
#[test]
fn disabled_policy_skips_later_targets_without_storing_retry_errors() {
    let enabled = Arc::new(AtomicBool::new(true));
    let mut script = Script::new();
    script.disable = Some(enabled.clone());
    script.reply(&label_reply());
    let (root, manager, initial) = fixture(script.clone(), 10);
    let first = source_session(&manager, &root);
    let second = source_session(&manager, &root);
    let background = Background::with_config(
        manager.clone(),
        initial.results.clone(),
        BackgroundConfig {
            wait: Duration::ZERO,
            policy: Some(Arc::new(move |role| {
                Ok((role == "background" && enabled.load(Ordering::Acquire), 10))
            })),
            ..Default::default()
        },
    );
    background.tick(&AtomicBool::new(false)).unwrap();
    assert_eq!(lock(&script.requests).len(), 1);
    for session in [first, second] {
        let result = background
            .results
            .get("label", text(&session.info(), "id"))
            .unwrap();
        assert!(result.is_none());
    }
    cleanup(root, manager, background);
}
#[test]
fn cancellation_stops_model_without_recording_exchange_or_losing_source() {
    let script = Script::new();
    script.release.store(false, Ordering::Release);
    let (root, manager, initial) = fixture(script.clone(), 10);
    let session = source_session(&manager, &root);
    let id = text(&session.info(), "id").to_owned();
    let background = Background::with_config(
        manager.clone(),
        initial.results.clone(),
        BackgroundConfig {
            companion_timeout: Duration::from_millis(30),
            policy: Some(Arc::new(|_| Ok((true, 10)))),
            ..Default::default()
        },
    );
    let before = Instant::now();
    assert!(background.observe(&id, &AtomicBool::new(false)).is_err());
    assert!(before.elapsed() < Duration::from_secs(2));
    assert!(lock(&session.inner).state.view.label.is_none());
    assert_eq!(
        lock(&background.companion(&id).unwrap())
            .state
            .companion_exchanges,
        [] as [Value; 0]
    );
    script.release.store(true, Ordering::Release);
    cleanup(root, manager, background);
}
#[test]
fn companion_batches_bound_truncated_evidence_and_keep_shell_outcomes_explicit() {
    let script = Script::new();
    let (root, manager, background) = fixture(script, 10);
    let session = source_session(&manager, &root);
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"t"}),
                AppendClass::Normal,
            )
            .unwrap();
        session.append(&mut owner,"message","message",json!({"role":"tool","text":"é".repeat(5000),"tool_call_id":"c","facts":{"shell":{"exit_code":7,"background":false}}}),AppendClass::Normal).unwrap();
        let batch = companion_batch(&owner).unwrap();
        let source = batch.sources.last().unwrap();
        assert!(source.truncated);
        assert_eq!(source.exit_code, Some(7));
        assert_eq!(source.outcome, "recorded tool success");
        assert!(
            source
                .content
                .ends_with("[explicitly truncated source event]")
        );
        assert!(serde_json::to_vec(&batch).unwrap().len() <= BATCH_BYTES);
    }
    cleanup(root, manager, background);
}
#[test]
fn audit_budget_is_shared_and_reopens_after_rolling_hour() {
    let budget = AuditBudget::default();
    let now: Time = "2026-10-23T12:00:00Z".parse().unwrap();
    assert!(!budget.claim_at(0, now));
    assert!(budget.claim_at(1, now));
    assert!(!budget.claim_at(1, now + ChronoDuration::minutes(59)));
    assert!(budget.claim_at(1, now + ChronoDuration::hours(1)));
}

type AuditRecord = (ev_protocol::Goal, Vec<Value>);
#[derive(Clone)]
struct CaptureAudit {
    requests: Arc<Mutex<Vec<AuditRecord>>>,
    blocking: bool,
}
impl crate::GoalAuditor for CaptureAudit {
    fn audit(
        &self,
        events: &[Value],
        goal: &ev_protocol::Goal,
        cancel: &AtomicBool,
    ) -> Result<ev_protocol::Verdict> {
        lock(&self.requests).push((goal.clone(), events.to_vec()));
        if self.blocking {
            while !cancel.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(2));
            }
            return Err(SessionError::unavailable("cancelled"));
        }
        Ok(ev_protocol::Verdict {
            turn: "last".into(),
            verdict: "verified".into(),
            reason: "proven".into(),
            ..Default::default()
        })
    }
}
fn audit_fixture(blocking: bool) -> (PathBuf, Arc<Manager>, Arc<Background>, CaptureAudit) {
    let root = std::env::temp_dir().join(format!("ev-audit-test-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let auditor = CaptureAudit {
        requests: Arc::default(),
        blocking,
    };
    let mut config = Config::new(root.join("sessions"));
    config.config_directory = root.join("home");
    config.user_home = root.clone();
    config.auditor = Some(Arc::new(auditor.clone()));
    let manager = Arc::new(Manager::open(config).unwrap());
    let results = Arc::new(Store::new(root.join("results")));
    let background = Background::with_config(
        manager.clone(),
        results,
        BackgroundConfig {
            wait: Duration::ZERO,
            policy: Some(Arc::new(|role| Ok((role == "decisions", 10)))),
            ..Default::default()
        },
    );
    (root, manager, background, auditor)
}
fn record_turn(session: &Session, turn: &str, prompt: &str) {
    let mut owner = lock(&session.inner);
    let input = new_id();
    session
        .append(
            &mut owner,
            "input",
            "input",
            json!({"id":input,"text":prompt,"mode":"queue"}),
            AppendClass::Normal,
        )
        .unwrap();
    session
        .append(
            &mut owner,
            "turn.start",
            "turn_start",
            json!({"id":turn}),
            AppendClass::Normal,
        )
        .unwrap();
    session
        .append(
            &mut owner,
            "message",
            "message",
            json!({"role":"user","text":prompt,"input":input}),
            AppendClass::Normal,
        )
        .unwrap();
    session
        .append(
            &mut owner,
            "message",
            "message",
            json!({"role":"assistant","text":"done"}),
            AppendClass::Normal,
        )
        .unwrap();
    session
        .append(
            &mut owner,
            "turn.end",
            "turn_end",
            json!({"id":turn,"status":"done"}),
            AppendClass::Normal,
        )
        .unwrap();
}
#[test]
fn ordinary_audit_uses_latest_turn_request_instead_of_first_session_input() {
    let (root, manager, background, auditor) = audit_fixture(false);
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            Settings {
                permissions: "ask".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    record_turn(&session, "first", "Say hello");
    record_turn(&session, "last", "Implement the new feature");
    background.tick(&AtomicBool::new(false)).unwrap();
    let requests = lock(&auditor.requests);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].0.objective, "Implement the new feature");
    assert!(
        requests[0]
            .1
            .iter()
            .filter(|event| event["seq"].as_u64().unwrap_or_default() >= requests[0].0.since)
            .all(|event| text(&event["input"], "text") != "Say hello")
    );
    drop(requests);
    cleanup(root, manager, background);
}
#[test]
fn shutdown_cancels_inflight_audit_and_joins_worker() {
    let (root, manager, background, auditor) = audit_fixture(true);
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            Settings {
                permissions: "ask".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    record_turn(&session, "last", "Inspect this work");
    background.start().unwrap();
    let until = Instant::now() + Duration::from_secs(2);
    while lock(&auditor.requests).is_empty() {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(2));
    }
    let start = Instant::now();
    background.shutdown().unwrap();
    assert!(start.elapsed() < Duration::from_secs(1));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn uncertain_companion_exchange_retries_exact_bytes_without_a_second_model_call() {
    let script = Script::new();
    script.reply(&label_reply());
    let (root, manager, background) = fixture(script.clone(), 1);
    let session = source_session(&manager, &root);
    let id = text(&session.info(), "id").to_owned();
    let companion = background.companion(&id).unwrap();
    lock(&companion).journal.fail_next_sync();
    assert!(background.observe(&id, &AtomicBool::new(false)).is_err());
    assert!(lock(&session.inner).state.view.label.is_none());
    assert!(lock(&companion).journal.pending());
    let label = background.observe(&id, &AtomicBool::new(false)).unwrap();
    assert_eq!(label["through"], 2);
    assert_eq!(lock(&script.requests).len(), 1);
    assert_eq!(lock(&companion).state.companion_exchanges.len(), 1);
    assert_eq!(
        session
            .events()
            .iter()
            .filter(|event| text(event, "type") == "observation")
            .count(),
        1
    );
    drop(companion);
    cleanup(root, manager, background);
}

#[test]
fn waiting_for_the_shared_audit_slot_cancels_without_spending_quota() {
    let budget = AuditBudget::default();
    let held = budget.acquire(&AtomicBool::new(false)).unwrap();
    let cancel = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            thread::sleep(Duration::from_millis(20));
            cancel.store(true, Ordering::Release);
        });
        assert!(budget.acquire(&cancel).is_err());
    });
    drop(held);
    assert!(budget.claim(1));
}

#[test]
fn decisions_disabled_while_waiting_for_shared_slot_does_not_dispatch_or_spend() {
    let (root, manager, original, auditor) = audit_fixture(false);
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            Settings {
                permissions: "ask".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    record_turn(&session, "last", "Implement the requested fix");
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let enabled = Arc::new(AtomicBool::new(true));
    let policy_calls = calls.clone();
    let policy_enabled = enabled.clone();
    let background = Background::with_config(
        manager.clone(),
        original.results.clone(),
        BackgroundConfig {
            wait: Duration::ZERO,
            policy: Some(Arc::new(move |_| {
                policy_calls.fetch_add(1, Ordering::AcqRel);
                Ok((policy_enabled.load(Ordering::Acquire), 1))
            })),
            ..Default::default()
        },
    );
    drop(original);
    let held = manager
        .config
        .audit_budget
        .acquire(&AtomicBool::new(false))
        .unwrap();
    thread::scope(|scope| {
        let pending =
            scope.spawn(|| background.tick_audits(&[session.info()], &AtomicBool::new(false)));
        let until = Instant::now() + Duration::from_secs(1);
        while calls.load(Ordering::Acquire) < 2 {
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(2));
        }
        enabled.store(false, Ordering::Release);
        drop(held);
        pending.join().unwrap().unwrap();
    });
    assert_eq!(lock(&auditor.requests).len(), 0);
    assert!(manager.config.audit_budget.claim(1));
    cleanup(root, manager, background);
}

#[test]
fn panicking_background_provider_returns_without_waiting_for_timeout() {
    struct PanicProvider;
    impl Provider for PanicProvider {
        fn model(&self) -> &'static str {
            "panic"
        }
        fn complete(
            &self,
            _request: &Request,
            _cancel: &AtomicBool,
            _progress: &mut dyn FnMut(Progress),
        ) -> std::result::Result<Response, Error> {
            panic!("injected provider panic")
        }
    }
    let (root, manager, background) = fixture(Script::new(), 10);
    let start = Instant::now();
    let error = background
        .complete_bounded(&PanicProvider, &Request::default(), &AtomicBool::new(false))
        .unwrap_err();
    assert!(error.message.contains("panicked"));
    assert!(start.elapsed() < Duration::from_secs(1));
    background.tick(&AtomicBool::new(false)).unwrap();
    cleanup(root, manager, background);
}

#[test]
fn already_audited_cold_session_is_not_loaded_by_periodic_tick() {
    let (root, manager, background, auditor) = audit_fixture(false);
    let id = new_id();
    let session = manager
        .create(
            &id,
            root.to_str().unwrap(),
            vec![],
            Settings {
                permissions: "ask".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    record_turn(&session, "last", "Implement the requested fix");
    background.tick(&AtomicBool::new(false)).unwrap();
    session.shutdown().unwrap();
    lock(&manager.sessions).remove(&id);
    drop(session);
    background.tick(&AtomicBool::new(false)).unwrap();
    assert!(!lock(&manager.sessions).contains_key(&id));
    assert_eq!(lock(&auditor.requests).len(), 1);
    cleanup(root, manager, background);
}

#[test]
fn shutdown_cancels_provider_preparation_even_for_a_manual_call() {
    let (root, manager, background) = fixture(Script::new(), 10);
    let started = AtomicBool::new(false);
    thread::scope(|scope| {
        let pending = scope.spawn(|| {
            background.call_bounded(&AtomicBool::new(false), |cancel| {
                started.store(true, Ordering::Release);
                while !cancel.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(2));
                }
                Err::<(), _>(SessionError::unavailable("cancelled preparation"))
            })
        });
        let until = Instant::now() + Duration::from_secs(1);
        while !started.load(Ordering::Acquire) {
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(2));
        }
        let stop = Instant::now();
        background.shutdown().unwrap();
        assert!(pending.join().unwrap().is_err());
        assert!(stop.elapsed() < Duration::from_secs(1));
    });
    cleanup(root, manager, background);
}

#[test]
fn failed_scheduler_join_still_joins_sync_worker_and_closes_companions() {
    let (root, manager, background) = fixture(Script::new(), 10);
    let id = new_id();
    drop(background.companion(&id).unwrap());
    let joined = Arc::new(AtomicBool::new(false));
    let completed = joined.clone();
    let stopped = background.clone();
    *lock(&background.worker) = Some(thread::spawn(|| panic!("injected scheduler failure")));
    *lock(&background.memory_worker) = Some(thread::spawn(move || {
        while !stopped.stopped.load(Ordering::Acquire) {
            thread::sleep(Duration::from_millis(2));
        }
        completed.store(true, Ordering::Release);
    }));
    assert!(background.shutdown().is_err());
    assert!(joined.load(Ordering::Acquire));
    assert_eq!(lock(&background.companions).len(), 0);
    let path = manager
        .config
        .directory
        .join("companions")
        .join(format!("{}.jsonl", ev_protocol::companion_id(&id)));
    drop(Journal::open(&path).unwrap());
    cleanup(root, manager, background);
}

fn native_source_session(manager: &Manager, root: &Path) -> Arc<Session> {
    let session = source_session(manager, root);
    let sentinel = "opaque-native-sentinel".repeat(600);
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"t"}),
                AppendClass::Normal,
            )
            .unwrap();
        for index in 0..7 {
            session.append(&mut owner, "message", "message", json!({
                "role":"assistant", "phase":"commentary", "text":"visible assistant evidence",
                "future":{"encrypted_content":"unrelated metadata"},
                "tool_calls":[{"id":format!("c{index}"),"name":"shell","arguments":{"command":"check","encrypted_content":"readable argument"}}],
                "replay":{"provider":"codex-output","model":"native","future":"retained replay metadata","items":[
                    {"type":"reasoning","encrypted_content":sentinel,"summary":[{"type":"summary_text","text":"visible reasoning summary"}],"content":[{"text":"visible reasoning content"}],"future":{"encrypted_content":"nested evidence"}},
                    {"type":"message","phase":"commentary","content":[{"type":"output_text","text":"visible native text"}]},
                    {"type":"function_call","call_id":format!("c{index}"),"name":"shell"}
                ]}
            }), AppendClass::Normal).unwrap();
        }
        session.append(&mut owner, "message", "message", json!({"role":"tool","tool_call_id":"c6","text":"validation failed; release blocked","failed":true,"facts":{"shell":{"exit_code":7,"background":false}},"edit":{"path":"result.txt","status":"retained"}}), AppendClass::Normal).unwrap();
    }
    session
}

#[test]
fn companion_request_omits_native_ciphertext_and_cites_later_outcome() {
    let script = Script::new();
    let (root, manager, background) = fixture(script.clone(), 10);
    let session = native_source_session(&manager, &root);
    let id = text(&session.info(), "id").to_owned();
    let before = session.events();
    let messages = lock(&session.inner).state.messages();
    let path = manager.config.directory.join(format!("{id}.jsonl"));
    let durable = fs::read(&path).unwrap();
    let outcome = before.last().unwrap();
    let seq = outcome["seq"].as_u64().unwrap();
    let reply = |citation| {
        json!({"label":{"title":"Validation blocked","state":"working","summary":"Release blocked by validation"},"milestones":[{"seq":citation,"title":"Validation failed","detail":"Release remains blocked"}]}).to_string()
    };
    script.reply(&reply(1));
    assert!(background.observe(&id, &AtomicBool::new(false)).is_err());
    assert!(lock(&session.inner).state.view.label.is_none());
    let request = lock(&script.requests)[0].clone();
    let input = &request.messages.last().unwrap().text;
    assert!(!input.contains("opaque-native-sentinel"));
    let batch: Value = serde_json::from_str(input).unwrap();
    assert!(input.len() <= BATCH_BYTES);
    let sources = batch["sources"].as_array().unwrap();
    assert!(sources.len() <= 32);
    assert_eq!(batch["base"], 0);
    assert_eq!(batch["through"], seq);
    assert_eq!(
        sources.iter().map(|s| s["seq"].clone()).collect::<Vec<_>>(),
        before
            .iter()
            .filter(|e| source_kind(text(e, "type")))
            .map(|e| e["seq"].clone())
            .collect::<Vec<_>>()
    );
    for (source, original) in sources
        .iter()
        .zip(before.iter().filter(|e| source_kind(text(e, "type"))))
    {
        assert_eq!(source["truncated"], false);
        let mut expected = original.clone();
        if expected["message"]["replay"]["provider"] == "codex-output" {
            expected["message"]["replay"]["items"][0]
                .as_object_mut()
                .unwrap()
                .remove("encrypted_content");
        }
        assert_eq!(
            serde_json::from_str::<Value>(source["content"].as_str().unwrap()).unwrap(),
            expected
        );
        if original["message"]["role"] == "assistant" {
            assert_eq!(
                serde_json::from_str::<Value>(source["calls"].as_str().unwrap()).unwrap(),
                original["message"]["tool_calls"]
            );
        }
    }
    assert_legacy_batch_excludes_outcome(&batch, &before);
    let last = sources.last().unwrap();
    assert_eq!(last["outcome"], "recorded tool failure");
    assert_eq!(last["exit_code"], 7);
    assert_eq!(last["running"], false);
    assert_eq!(fs::read(&path).unwrap(), durable);
    script.reply(&reply(seq));
    let label = background.observe(&id, &AtomicBool::new(false)).unwrap();
    assert_eq!(label["through"], seq);
    assert_eq!(label["timeline"][0]["seq"], seq);
    assert_eq!(
        serde_json::from_value::<Time>(label["timeline"][0]["time"].clone()).unwrap(),
        serde_json::from_value::<Time>(outcome["time"].clone()).unwrap()
    );
    let events = session.events();
    assert_eq!(&events[..before.len()], before);
    assert!(fs::read(&path).unwrap().starts_with(&durable));
    assert_eq!(lock(&session.inner).state.messages(), messages);
    assert_eq!(&Journal::snapshot(&path).unwrap()[..before.len()], before);
    assert_eq!(
        background.observe(&id, &AtomicBool::new(false)).unwrap(),
        label
    );
    assert_eq!(lock(&script.requests).len(), 2);
    cleanup(root, manager, background);
}

fn assert_legacy_batch_excludes_outcome(batch: &Value, originals: &[Value]) {
    // compare identical source clips, then replay the former packing limit
    let mut unprojected = batch.clone();
    for (source, original) in unprojected["sources"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .zip(originals.iter().filter(|e| source_kind(text(e, "type"))))
    {
        let raw = serde_json::to_string(original).unwrap();
        source["truncated"] = json!(raw.len() > 4096);
        source["content"] = json!(if raw.len() > 4096 {
            format!("{}\n[explicitly truncated source event]", clip(&raw, 4096))
        } else {
            raw
        });
    }
    let unprojected_bytes = serde_json::to_vec(&unprojected).unwrap().len();
    assert!(unprojected_bytes > BATCH_BYTES);
    let mut legacy = json!({"base":0,"through":0,"sources":[],"milestones":[]});
    for source in unprojected["sources"].as_array().unwrap() {
        legacy["sources"]
            .as_array_mut()
            .unwrap()
            .push(source.clone());
        if serde_json::to_vec(&legacy).unwrap().len() > BATCH_BYTES {
            legacy["sources"].as_array_mut().unwrap().pop();
            break;
        }
        legacy["through"] = source["seq"].clone();
    }
    assert!(legacy["through"].as_u64().unwrap() < batch["through"].as_u64().unwrap());
    eprintln!(
        "same-source serialized batch bytes: {unprojected_bytes} -> {}; packed source counts: {} -> {}",
        serde_json::to_vec(batch).unwrap().len(),
        legacy["sources"].as_array().unwrap().len(),
        batch["sources"].as_array().unwrap().len()
    );
}

#[test]
fn companion_source_projection_preserves_unknown_and_malformed_data() {
    let native = json!({"provider":"codex-output","model":"native","items":[{"type":"reasoning","encrypted_content":"opaque","summary":[{"text":"readable"}]}]});
    for replay in [
        Value::Null,
        json!("malformed"),
        json!({}),
        json!({"provider":"codex-output"}),
        json!({"provider":"codex-output","items":{}}),
        json!({"provider":"codex-output","items":null}),
        json!({"items":native["items"]}),
        json!({"provider":42,"items":native["items"]}),
        json!({"provider":"chat","items":native["items"]}),
        json!({"provider":"future-native","items":native["items"]}),
    ] {
        let event = json!({"type":"message","message":{"role":"assistant","replay":replay}});
        assert_eq!(
            companion_source_text(&event).unwrap(),
            serde_json::to_string(&event).unwrap()
        );
    }
    for event in [
        Value::Null,
        json!(7),
        json!({"type":"message"}),
        json!({"type":"message","message":false}),
        json!({"type":"input","input":{"replay":native}}),
        json!({"type":"input","message":{"role":"assistant","replay":native}}),
        json!({"type":"message","message":{"role":"tool","replay":native}}),
        json!({"type":"message","message":{"role":"user","replay":native}}),
    ] {
        assert_eq!(
            companion_source_text(&event).unwrap(),
            serde_json::to_string(&event).unwrap()
        );
    }
    for provider in ["", "codex", "codex-output"] {
        let items = json!([
            null, 42, "unknown", [],
            {"encrypted_content":"missing item type"},
            {"type":"future","encrypted_content":"unknown item"},
            {"type":"message","encrypted_content":"unrelated item field"},
            {"type":"reasoning","encrypted_content":{"text":"malformed but readable"}},
            {"type":"reasoning","encrypted_content":null},
            {"type":"function_call","arguments":{"encrypted_content":"nested arguments"}},
            {"type":"reasoning","encrypted_content":"opaque","summary":[{"text":"readable"}],"future":{"encrypted_content":"nested metadata"}},
            {"type":"compaction","encrypted_content":"opaque","future":42},
            {"type":"compaction_summary","encrypted_content":"opaque","summary":"visible checkpoint"}
        ]);
        let original = json!({"type":"message","encrypted_content":"event metadata","message":{"role":"assistant","text":"{\"encrypted_content\":\"visible JSON\"}","replay":{"provider":provider,"model":"native","encrypted_content":"replay metadata","items":items}}});
        let mut expected = original.clone();
        for index in 10..13 {
            expected["message"]["replay"]["items"][index]
                .as_object_mut()
                .unwrap()
                .remove("encrypted_content");
        }
        let before = serde_json::to_string(&original).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&companion_source_text(&original).unwrap()).unwrap(),
            expected
        );
        assert_eq!(serde_json::to_string(&original).unwrap(), before);
    }
}

#[test]
fn companion_request_keeps_utf8_clipping_after_native_projection() {
    let script = Script::new();
    script.reply(&label_reply());
    let (root, manager, background) = fixture(script.clone(), 10);
    let session = source_session(&manager, &root);
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"t"}),
                AppendClass::Normal,
            )
            .unwrap();
        session.append(&mut owner,"message","message",json!({"role":"assistant","replay":{"provider":"codex-output","model":"native","items":[{"type":"reasoning","encrypted_content":"opaque-native-sentinel".repeat(600),"summary":[{"text":"é界𐐀".repeat(1000)}]}]},"text":"readable but beyond clip"}),AppendClass::Normal).unwrap();
    }
    let original = session.events().last().unwrap().clone();
    // projection rebuilds object order; test clipping against that stage's
    // exact output with either sorted or insertion-ordered JSON maps.
    let bytes = companion_source_text(&original).unwrap();
    assert!(bytes.len() > 4096);
    let id = text(&session.info(), "id").to_owned();
    background.observe(&id, &AtomicBool::new(false)).unwrap();
    let requests = lock(&script.requests);
    let input = &requests[0].messages.last().unwrap().text;
    assert!(!input.contains("opaque-native-sentinel"));
    assert!(input.len() <= BATCH_BYTES);
    let batch: Value = serde_json::from_str(input).unwrap();
    let source = batch["sources"].as_array().unwrap().last().unwrap();
    assert_eq!(source["truncated"], true);
    let clipped = source["content"]
        .as_str()
        .unwrap()
        .strip_suffix("\n[explicitly truncated source event]")
        .unwrap();
    assert!(bytes.starts_with(clipped));
    assert!(clipped.len() <= 4096);
    assert!(clipped.len() > 4092);
    assert!(!bytes.is_char_boundary(clipped.len() + 1));
    drop(requests);
    cleanup(root, manager, background);
}

#[test]
fn a_label_not_yet_due_leaves_its_session_unloaded() {
    let script = Script::new();
    let (root, manager, background) = fixture(script.clone(), 10);
    let session = source_session(&manager, &root);
    let id = text(&session.info(), "id").to_owned();
    drop(session);
    let listed = manager.describe(&id).unwrap();
    let marker = format!("0:{}", listed["source_seq"].as_u64().unwrap());
    // a failed label waits `retry` before it runs again.
    background
        .save_result(
            "label",
            &id,
            &marker,
            None,
            Err(SessionError::unavailable("the model failed")),
        )
        .unwrap();
    background.shutdown().unwrap();
    manager.shutdown().unwrap();
    let mut config = Config::new(root.join("sessions"));
    config.config_directory = root.join("home");
    config.user_home = root.clone();
    config.runtime = Some(Arc::new(script.clone()));
    let manager = Arc::new(Manager::open(config).unwrap());
    let background = Background::with_config(
        manager.clone(),
        Arc::new(Store::new(root.join("results"))),
        BackgroundConfig {
            policy: Some(Arc::new(|role| Ok((role != "decisions", 10)))),
            ..Default::default()
        },
    );
    background.tick(&AtomicBool::new(false)).unwrap();
    assert!(!lock(&manager.sessions).contains_key(&id));
    assert!(lock(&script.requests).is_empty());
    cleanup(root, manager, background);
}

#[test]
fn ticks_unload_settled_sessions_and_leave_them_unloaded() {
    let script = Script::new();
    let root = std::env::temp_dir().join(format!("ev-background-test-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let mut config = Config::new(root.join("sessions"));
    config.config_directory = root.join("home");
    config.user_home = root.clone();
    config.runtime = Some(Arc::new(script.clone()));
    config.unload_after = Duration::ZERO;
    let manager = Arc::new(Manager::open(config).unwrap());
    let background = Background::with_config(
        manager.clone(),
        Arc::new(Store::new(root.join("results"))),
        BackgroundConfig {
            policy: Some(Arc::new(|role| Ok((role != "decisions", 10)))),
            wait: Duration::ZERO,
            ..Default::default()
        },
    );
    // a finished turn, which the label pass then observes.
    {
        let session = manager
            .create(
                &new_id(),
                root.to_str().unwrap(),
                vec![],
                Settings {
                    provider: "test".into(),
                    permissions: "full-access".into(),
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        session
            .submit("client", crate::tests::input("hello"))
            .unwrap();
        crate::tests::wait(|| {
            text(&session.info(), "status") == "idle" && session.info()["ended"].is_object()
        });
    }
    let tick = || background.tick(&AtomicBool::new(false)).unwrap();
    crate::tests::wait(|| {
        tick();
        lock(&manager.sessions).is_empty()
    });
    let requests = lock(&script.requests).len();
    // nothing is due: later ticks load nothing and call no model.
    for _ in 0..3 {
        tick();
        assert!(lock(&manager.sessions).is_empty());
    }
    assert_eq!(lock(&script.requests).len(), requests);
    cleanup(root, manager, background);
}
