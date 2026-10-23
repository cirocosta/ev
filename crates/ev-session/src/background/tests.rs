use super::*;
use crate::{Config, Input, RuntimeFactory};
use ev_provider::{Error, Progress};
use std::collections::VecDeque;
use std::path::PathBuf;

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
    let jobs = Arc::new(Jobs::open(root.join("routines.json")).unwrap());
    let results = Arc::new(Store::new(root.join("results")));
    let background = Background::with_config(
        manager.clone(),
        jobs,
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
                false,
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
        background.jobs.clone(),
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
        initial.jobs.clone(),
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
        initial.jobs.clone(),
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
                false,
            )
            .unwrap();
        session.append(&mut owner,"message","message",json!({"role":"tool","text":"é".repeat(5000),"tool_call_id":"c","facts":{"shell":{"exit_code":7,"background":false}}}),false).unwrap();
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
fn job(root: &Path, id: &str) -> Job {
    Job {
        id: id.into(),
        name: "work".into(),
        prompt: "Inspect the work".into(),
        cwd: root.to_string_lossy().into(),
        enabled: true,
        schedule: ev_store::routine::Schedule {
            every: "5m".into(),
            ..Default::default()
        },
        ..Default::default()
    }
}
#[test]
fn workflow_dispatch_records_recoverable_input_and_enforces_ask_permissions() {
    let script = Script::new();
    script.release.store(false, Ordering::Release);
    let (root, manager, background) = fixture(script.clone(), 10);
    let id = new_id();
    background
        .jobs
        .put(job(&root, &id), background.now())
        .unwrap();
    let result = background
        .run_workflow(&id, &AtomicBool::new(false))
        .unwrap();
    let session = manager.get(text(&result, "session")).unwrap();
    assert_eq!(
        lock(&session.inner).state.session["settings"]["permissions"],
        "ask"
    );
    assert!(session.events()[0]["session"]["routine"]["input"].is_object());
    assert_eq!(
        session
            .events()
            .iter()
            .filter(|event| text(event, "type") == "input")
            .count(),
        1
    );
    assert!(
        background
            .run_workflow(&id, &AtomicBool::new(false))
            .is_err()
    );
    script.release.store(true, Ordering::Release);
    cleanup(root, manager, background);
}
#[test]
fn workflow_header_recovery_survives_removed_definition() {
    let script = Script::new();
    script.release.store(false, Ordering::Release);
    let (root, manager, background) = fixture(script.clone(), 10);
    let run = new_id();
    let input = Input {
        id: new_id(),
        text: "committed".into(),
        mode: "queue".into(),
        ..Default::default()
    };
    let session=manager.create_raw(json!({"id":run,"cwd":root,"settings":{"provider":"test","permissions":"ask"},"routine":{"id":new_id(),"name":"removed","input":input}}),vec![]).unwrap();
    background
        .recover_workflows(&AtomicBool::new(false))
        .unwrap();
    background
        .recover_workflows(&AtomicBool::new(false))
        .unwrap();
    assert_eq!(
        session
            .events()
            .iter()
            .filter(|event| text(event, "type") == "input")
            .count(),
        1
    );
    script.release.store(true, Ordering::Release);
    cleanup(root, manager, background);
}
#[test]
fn github_observation_queue_keeps_versions_until_durable_run_acknowledges() {
    let script = Script::new();
    let (root, manager, background) = fixture(script, 10);
    let id = new_id();
    let now = background.now();
    let mut job = job(&root, &id);
    job.activated = Some(now);
    job.created = Some(now);
    job.trigger = Some(ev_store::routine::Trigger {
        kind: "github".into(),
        repository: "o/r".into(),
        ..Default::default()
    });
    let initial =
        json!({"kind":"github","id":"o/r#1","version":"one","time":now-ChronoDuration::days(1)});
    assert_eq!(
        background
            .github_observations(&job, vec![initial.clone()])
            .unwrap(),
        [] as [Value; 0]
    );
    let mut changed = initial;
    changed["version"] = json!("two");
    let pending = background
        .github_observations(&job, vec![changed.clone()])
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        background.github_observations(&job, vec![changed]).unwrap(),
        pending
    );
    let source = &pending[0];
    let marker = format!("github:{}:{}", text(source, "id"), text(source, "version"));
    let run = execution_id(&id, &marker);
    let _session = manager
        .create(
            &run,
            root.to_str().unwrap(),
            vec![],
            Settings {
                permissions: "ask".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    assert_eq!(
        background.github_observations(&job, vec![]).unwrap(),
        [] as [Value; 0]
    );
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

#[test]
fn source_queue_overflow_keeps_the_previous_poll_cursor_atomic() {
    let (root, manager, background) = fixture(Script::new(), 10);
    let now = background.now();
    let mut job = job(&root, &new_id());
    job.activated = Some(now);
    job.trigger = Some(ev_store::routine::Trigger {
        kind: "github".into(),
        repository: "o/r".into(),
        ..Default::default()
    });
    let sources=(0..129).map(|id|json!({"kind":"github","id":format!("o/r#{id}"),"version":"first","time":now+ChronoDuration::seconds(1)})).collect();
    assert!(background.github_observations(&job, sources).is_err());
    let stored = background
        .results
        .get("workflow-sources", &job.id)
        .unwrap()
        .unwrap();
    assert_eq!(stored.data["entities"], json!({}));
    let pending=background.github_observations(&job,vec![json!({"kind":"github","id":"o/r#1","version":"first","time":now+ChronoDuration::seconds(1)})]).unwrap();
    assert_eq!(pending.len(), 1);
    cleanup(root, manager, background);
}
#[test]
fn one_shot_schedule_retries_failed_slot_and_finishes_after_success() {
    let (root, manager, background) = fixture(Script::new(), 10);
    let now = background.now();
    let mut job = job(&root, &new_id());
    job.updated = Some(now);
    job.schedule = ev_store::routine::Schedule {
        at: Some(now + ChronoDuration::minutes(5)),
        ..Default::default()
    };
    assert_eq!(background.next_workflow(&job).unwrap(), job.schedule.at);
    let marker = stamp(job.schedule.at.unwrap());
    background
        .results
        .put(RunResult {
            routine: "jobs".into(),
            target: job.id.clone(),
            marker: marker.clone(),
            time: now + ChronoDuration::minutes(6),
            error: "failed".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(background.next_workflow(&job).unwrap(), job.schedule.at);
    background
        .results
        .put(RunResult {
            routine: "jobs".into(),
            target: job.id.clone(),
            marker,
            time: now + ChronoDuration::minutes(6),
            data: json!({"session":"recorded"}),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(background.next_workflow(&job).unwrap(), None);
    cleanup(root, manager, background);
}
#[test]
fn user_workflows_run_when_optional_background_models_are_disabled() {
    let script = Script::new();
    let (root, manager, initial) = fixture(script, 0);
    let background = Background::with_config(
        manager.clone(),
        initial.jobs.clone(),
        initial.results.clone(),
        BackgroundConfig {
            policy: Some(Arc::new(|_| Ok((false, 0)))),
            ..Default::default()
        },
    );
    let id = new_id();
    background
        .jobs
        .put(job(&root, &id), background.now())
        .unwrap();
    assert!(
        background
            .run_workflow(&id, &AtomicBool::new(false))
            .unwrap()["session"]
            .is_string()
    );
    cleanup(root, manager, background);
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
            return Err(SessionError::new("unavailable", "cancelled"));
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
    let jobs = Arc::new(Jobs::open(root.join("routines.json")).unwrap());
    let results = Arc::new(Store::new(root.join("results")));
    let background = Background::with_config(
        manager.clone(),
        jobs,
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
            false,
        )
        .unwrap();
    session
        .append(
            &mut owner,
            "turn.start",
            "turn_start",
            json!({"id":turn}),
            false,
        )
        .unwrap();
    session
        .append(
            &mut owner,
            "message",
            "message",
            json!({"role":"user","text":prompt,"input":input}),
            false,
        )
        .unwrap();
    session
        .append(
            &mut owner,
            "message",
            "message",
            json!({"role":"assistant","text":"done"}),
            false,
        )
        .unwrap();
    session
        .append(
            &mut owner,
            "turn.end",
            "turn_end",
            json!({"id":turn,"status":"done"}),
            false,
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
