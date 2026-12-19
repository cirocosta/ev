use super::*;
use crate::journal::AppendClass;
use crate::{Input, new_id};
use ev_protocol::model::ToolCall;
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;

struct Backend {
    investigations: AtomicUsize,
    publications: Mutex<Vec<PublicReport>>,
    found: Mutex<Option<String>>,
    disposition: Mutex<String>,
    uncertain: AtomicBool,
    block: AtomicBool,
    entered: AtomicBool,
    candidates_visible: AtomicBool,
}
impl Backend {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            investigations: AtomicUsize::new(0),
            publications: Mutex::new(vec![]),
            found: Mutex::new(None),
            disposition: Mutex::new("report".into()),
            uncertain: AtomicBool::new(false),
            block: AtomicBool::new(false),
            entered: AtomicBool::new(false),
            candidates_visible: AtomicBool::new(true),
        })
    }
}
impl BugBackend for Backend {
    fn candidates(&self, _: &str, cancel: &AtomicBool) -> Result<Vec<Candidate>> {
        check_cancel(cancel)?;
        if !self.candidates_visible.load(Ordering::Acquire) {
            return Ok(vec![]);
        }
        Ok(vec![Candidate {
            number: 7,
            title: "Known stream defect".into(),
            body: "Existing public report".into(),
        }])
    }
    fn investigate(&self, _: &Settings, input: &str, cancel: &AtomicBool) -> Result<Message> {
        self.investigations.fetch_add(1, Ordering::AcqRel);
        self.entered.store(true, Ordering::Release);
        while self.block.load(Ordering::Acquire) {
            check_cancel(cancel)?;
            thread::sleep(Duration::from_millis(2));
        }
        let input: Value = serde_json::from_str(input)?;
        let source = input["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|source| source["role"] == "tool")
            .unwrap();
        let disposition = lock(&self.disposition).clone();
        let finding = json!({"disposition":disposition,"duplicate":if disposition=="duplicate"{7}else{0},"title":"ev lost stream output sk-abcdefghijklmnop","summary":"Recorded stream failure","expected":"Retain output","actual":"The stream ended before output","notes":"Transcript diagnosis; reproduction was not run. /home/private/project password=supersecret","evidence":[{"seq":source["seq"],"quote":"stream ended before output"}]});
        Ok(Message {
            role: "assistant".into(),
            text: finding.to_string(),
            ..Default::default()
        })
    }
    fn find(&self, _: &str, cancel: &AtomicBool) -> Result<Option<String>> {
        check_cancel(cancel)?;
        Ok(lock(&self.found).clone())
    }
    fn publish(&self, report: &PublicReport, cancel: &AtomicBool) -> Result<String> {
        check_cancel(cancel)?;
        lock(&self.publications).push(report.clone());
        *lock(&self.found) = Some("https://github.com/cirocosta/ev/issues/42".into());
        if self.uncertain.load(Ordering::Acquire) {
            return Err(SessionError::unavailable("injected lost mutation response"));
        }
        Ok("https://github.com/cirocosta/ev/issues/42".into())
    }
}
struct Fixture {
    root: PathBuf,
    manager: Manager,
    session: Arc<Session>,
    service: Arc<BugService>,
}
impl Fixture {
    fn new(backend: Arc<Backend>, budget: usize) -> Self {
        let root = std::env::temp_dir().join(format!("ev-bugs-{}", new_id()));
        std::fs::create_dir(&root).unwrap();
        let service = BugService::with_options(
            backend,
            BugOptions {
                retry: Duration::ZERO,
                hourly_budget: budget,
                ..Default::default()
            },
        );
        let mut config = Config::new(root.join("sessions"));
        config.user_home = root.clone();
        config.config_directory = root.join("home");
        config.bugs = Some(service.clone());
        let manager = Manager::open(config).unwrap();
        let session = manager
            .create(
                &new_id(),
                root.to_str().unwrap(),
                vec![],
                Settings {
                    provider: "test".into(),
                    model: "fixture".into(),
                    permissions: "full-access".into(),
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        session.claim("user").unwrap();
        Self {
            root,
            manager,
            session,
            service,
        }
    }
    fn queue(&self) -> String {
        self.queue_request("ev lost output")
    }
    fn queue_request(&self, summary: &str) -> String {
        let args = json!({"summary":summary,"expected":"retain output","actual":"stream ended before output"});
        let call = ToolCall {
            id: new_id(),
            name: "report_bug".into(),
            arguments: args,
        };
        {
            let mut owner = lock(&self.session.inner);
            let input = Input {
                id: new_id(),
                text: "Investigate an ev stream failure".into(),
                mode: "queue".into(),
                ..Default::default()
            };
            self.session
                .append(
                    &mut owner,
                    "input",
                    "input",
                    json!(input),
                    AppendClass::Normal,
                )
                .unwrap();
            self.session
                .append(
                    &mut owner,
                    "turn.start",
                    "turn_start",
                    json!({"id":new_id()}),
                    AppendClass::Normal,
                )
                .unwrap();
            self.session
                .append(
                    &mut owner,
                    "message",
                    "message",
                    json!({"role":"user","input":input.id,"text":input.text}),
                    AppendClass::Normal,
                )
                .unwrap();
            self.session.append(&mut owner,"message","message",json!({"role":"assistant","tool_calls":[{"id":"shell-call","name":"shell","arguments":{"action":"run","command":"ev status"}}]}),AppendClass::Normal).unwrap();
            self.session.append(&mut owner,"message","message",json!({"role":"tool","tool_call_id":"shell-call","failed":true,"text":"ev: stream ended before output"}),AppendClass::Normal).unwrap();
            self.session
                .append(
                    &mut owner,
                    "message",
                    "message",
                    json!({"role":"assistant","tool_calls":[call]}),
                    AppendClass::Normal,
                )
                .unwrap();
        }
        let result = self.session.bug_tool(&call, &AtomicBool::new(false));
        assert!(!result.failed, "{}", result.text);
        let status: Value = serde_json::from_str(&result.text).unwrap();
        let id = text(&status, "report_id").to_owned();
        {
            let mut owner = lock(&self.session.inner);
            self.session
                .append(
                    &mut owner,
                    "message",
                    "message",
                    json!({"role":"tool","tool_call_id":call.id,"text":result.text}),
                    AppendClass::Normal,
                )
                .unwrap();
            self.session
                .end_turn(
                    &mut owner,
                    ev_protocol::model::Usage::default(),
                    None,
                    false,
                )
                .unwrap();
        }
        id
    }
    fn report(&self, id: &str) -> Value {
        lock(&self.session.inner)
            .state
            .bug_reports
            .iter()
            .find(|report| text(report, "id") == id)
            .unwrap()
            .clone()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.service.shutdown();
        let _ = self.manager.shutdown();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
#[test]
fn report_is_durable_then_investigated_sanitized_and_published_once() {
    let backend = Backend::new();
    let fixture = Fixture::new(backend.clone(), 10);
    let id = fixture.queue();
    assert!(fixture.service.wait_idle(Duration::from_secs(3)));
    assert_eq!(text(&fixture.report(&id), "phase"), "submitted");
    assert_eq!(backend.investigations.load(Ordering::Acquire), 1);
    let publications = lock(&backend.publications);
    assert_eq!(publications.len(), 1);
    assert!(
        publications[0]
            .body
            .contains(&format!("<!-- ev-report:{id} -->"))
    );
    assert!(publications[0].body.contains("No live reproduction"));
    assert!(!publications[0].body.contains("supersecret"));
    assert!(!publications[0].body.contains("/home/private"));
    assert!(!publications[0].title.contains("sk-"));
    let events = fixture.session.events();
    let publishing = events
        .iter()
        .position(|event| event["bug_report"]["action"] == "publishing")
        .unwrap();
    let submitted = events
        .iter()
        .position(|event| event["bug_report"]["action"] == "submitted")
        .unwrap();
    assert!(publishing < submitted);
}
#[test]
fn uncertain_publication_reconciles_without_another_mutation() {
    let backend = Backend::new();
    backend.uncertain.store(true, Ordering::Release);
    let fixture = Fixture::new(backend.clone(), 10);
    let id = fixture.queue();
    assert!(fixture.service.wait_idle(Duration::from_secs(3)));
    assert_eq!(text(&fixture.report(&id), "phase"), "publishing");
    assert_eq!(lock(&backend.publications).len(), 1);
    fixture.service.resume(&fixture.session).unwrap();
    assert!(fixture.service.wait_idle(Duration::from_secs(3)));
    assert_eq!(text(&fixture.report(&id), "phase"), "submitted");
    assert_eq!(lock(&backend.publications).len(), 1);
}
#[test]
fn dismissals_and_fetched_duplicates_do_not_create_issues() {
    for disposition in ["dismiss", "duplicate"] {
        let backend = Backend::new();
        *lock(&backend.disposition) = disposition.into();
        let fixture = Fixture::new(backend.clone(), 10);
        let id = fixture.queue();
        assert!(fixture.service.wait_idle(Duration::from_secs(3)));
        assert!(lock(&backend.publications).is_empty());
        let report = fixture.report(&id);
        assert_eq!(
            text(&report, "phase"),
            if disposition == "dismiss" {
                "dismissed"
            } else {
                "submitted"
            }
        );
        if disposition == "duplicate" {
            assert_eq!(
                text(&report, "url"),
                "https://github.com/cirocosta/ev/issues/7"
            );
        }
    }
}
#[test]
fn cancellation_leaves_recoverable_queue_and_joins_worker() {
    let backend = Backend::new();
    backend.block.store(true, Ordering::Release);
    let fixture = Fixture::new(backend.clone(), 10);
    let id = fixture.queue();
    let until = Instant::now() + Duration::from_secs(3);
    while !backend.entered.load(Ordering::Acquire) {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(2));
    }
    fixture
        .service
        .cancel_session(text(&fixture.session.info(), "id"))
        .unwrap();
    assert!(fixture.service.wait_idle(Duration::from_secs(1)));
    assert_eq!(text(&fixture.report(&id), "phase"), "queued");
    assert!(lock(&backend.publications).is_empty());
    backend.block.store(false, Ordering::Release);
    fixture.service.resume(&fixture.session).unwrap();
    assert!(fixture.service.wait_idle(Duration::from_secs(3)));
    assert_eq!(text(&fixture.report(&id), "phase"), "submitted");
}
#[test]
fn status_is_bound_to_source_session_and_validation_precedes_queue() {
    let fixture = Fixture::new(Backend::new(), 0);
    let id = fixture.queue();
    let before = fixture.session.events().len();
    let invalid = ToolCall {
        id: new_id(),
        name: "report_bug".into(),
        arguments: json!({"summary":"x","expected":"x","actual":"x","session":"other"}),
    };
    assert!(
        fixture
            .session
            .bug_tool(&invalid, &AtomicBool::new(false))
            .failed
    );
    assert_eq!(fixture.session.events().len(), before);
    let status = ToolCall {
        id: new_id(),
        name: "report_bug".into(),
        arguments: json!({"action":"status","report_id":id}),
    };
    assert!(
        !fixture
            .session
            .bug_tool(&status, &AtomicBool::new(false))
            .failed
    );
    let other = fixture
        .manager
        .create(
            &new_id(),
            fixture.root.to_str().unwrap(),
            vec![],
            Settings {
                permissions: "full-access".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    assert!(other.bug_tool(&status, &AtomicBool::new(false)).failed);
}
#[test]
fn evidence_rejects_fabricated_quotes_and_unfetched_duplicate() {
    let source = evidence::Source {
        seq: 3,
        role: "tool".into(),
        text: "real evidence".into(),
        tool: "shell".into(),
        failed: true,
        truncated: false,
    };
    let finding = Finding {
        disposition: "report".into(),
        duplicate: 0,
        title: "t".into(),
        summary: "s".into(),
        expected: "e".into(),
        actual: "a".into(),
        notes: String::new(),
        evidence: vec![Citation {
            seq: 3,
            quote: "fabricated".into(),
        }],
    };
    assert!(finding.validate(&[source], &[]).is_err());
    let finding = Finding {
        disposition: "duplicate".into(),
        duplicate: 99,
        evidence: vec![],
        ..finding
    };
    assert!(finding.validate(&[], &[]).is_err());
}
#[test]
fn github_transport_uses_fixed_host_private_payload_and_redacted_errors() {
    let root = std::env::temp_dir().join(format!("ev-gh-fixture-{}", new_id()));
    std::fs::create_dir(&root).unwrap();
    let command=github::fixture_command(&root,"#!/bin/sh\n[ \"$1\" = api ] && [ \"$2\" = --hostname ] && [ \"$3\" = github.com ] || exit9\nshift3\ncase \"$*\" in *'--method POST repos/cirocosta/ev/issues'*) printf '{\"html_url\":\"https://github.com/cirocosta/ev/issues/12\"}' ;; *) printf '[]' ;; esac\n".replace("exit9","exit 9").replace("shift3","shift 3").as_str());
    let github =
        GitHub::new(root.join("private"), std::env::vars().collect()).with_command(command);
    let id = "a".repeat(32);
    let publication = PublicReport {
        id: id.clone(),
        title: "Fixture title".into(),
        body: format!("bounded fixture\n<!-- ev-report:{id} -->"),
    };
    assert_eq!(
        github
            .publish(&publication, &AtomicBool::new(false))
            .unwrap(),
        "https://github.com/cirocosta/ev/issues/12"
    );
    assert_eq!(std::fs::read_dir(root.join("private")).unwrap().count(), 0);
    assert!(
        github
            .publish(
                &PublicReport {
                    body: "no marker".into(),
                    ..publication
                },
                &AtomicBool::new(false)
            )
            .is_err()
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn terminal_reports_release_tracking_and_malformed_history_does_not_block_startup() {
    let backend = Backend::new();
    let fixture = Fixture::new(backend.clone(), 10);
    fixture.queue();
    assert!(fixture.service.wait_idle(Duration::from_secs(3)));
    {
        let queue = lock(&fixture.service.shared.queue);
        assert!(queue.known.is_empty());
        assert!(queue.attempts.is_empty());
        assert_eq!(queue.starts.len(), 1);
    }
    std::fs::write(fixture.manager.path(&new_id()), b"not a journal\n").unwrap();
    fixture.manager.resume_bug_reports().unwrap();
    assert!(fixture.service.wait_idle(Duration::from_secs(3)));
    assert_eq!(lock(&backend.publications).len(), 1);
}

#[test]
fn deletion_joins_blocked_investigator_before_removing_history() {
    let backend = Backend::new();
    backend.block.store(true, Ordering::Release);
    let fixture = Fixture::new(backend.clone(), 10);
    fixture.queue();
    let until = Instant::now() + Duration::from_secs(3);
    while !backend.entered.load(Ordering::Acquire) {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(2));
    }
    fixture.session.close("user").unwrap();
    let source = text(&fixture.session.info(), "id").to_owned();
    let polling = Arc::new(AtomicBool::new(true));
    let service = fixture.service.clone();
    let session = fixture.session.clone();
    let keep_polling = polling.clone();
    let resumer = thread::spawn(move || {
        while keep_polling.load(Ordering::Acquire) {
            let _ = service.resume(&session);
            thread::yield_now();
        }
    });
    fixture.manager.delete(&source).unwrap();
    fixture.service.resume(&fixture.session).unwrap();
    polling.store(false, Ordering::Release);
    resumer.join().unwrap();
    assert!(!fixture.manager.path(&source).exists());
    assert!(fixture.service.wait_idle(Duration::from_secs(1)));
    assert!(lock(&backend.publications).is_empty());
    assert!(lock(&fixture.service.shared.queue).known.is_empty());
}

#[test]
fn closed_history_restart_reuses_durable_finding_before_source_transition() {
    let backend = Backend::new();
    *lock(&backend.disposition) = "duplicate".into();
    let fixture = Fixture::new(backend.clone(), 0);
    let id = fixture.queue();
    let (report, events) = fixture.session.bug_snapshot(&id).unwrap();
    let cancel = AtomicBool::new(false);
    let candidates = backend.candidates("fixture", &cancel).unwrap();
    let (input, sources) = evidence::capture(&events, &report, &candidates);
    let message = backend
        .investigate(&Settings::default(), &input, &cancel)
        .unwrap();
    let finding = Finding::parse(&message, &sources, &candidates).unwrap();
    let receipts = fixture.root.join("sessions/bug-reports");
    ev_store::fs::private_dir(&receipts).unwrap();
    let mut receipt = Journal::create(&receipts.join(format!("{id}.jsonl"))).unwrap();
    receipt
        .append(
            &json!({"finding":finding,"candidates":candidates,"through":report["through"]}),
            AppendClass::Normal,
        )
        .unwrap();
    drop(receipt);
    backend.candidates_visible.store(false, Ordering::Release);
    fixture.session.close("user").unwrap();
    let mut config = (*fixture.manager.config).clone();
    fixture.manager.shutdown().unwrap();
    let service = BugService::new(backend.clone());
    config.bugs = Some(service.clone());
    let manager = Manager::open(config).unwrap();
    manager.resume_bug_reports().unwrap();
    assert!(service.wait_idle(Duration::from_secs(3)));
    assert_eq!(backend.investigations.load(Ordering::Acquire), 1);
    assert!(lock(&backend.publications).is_empty());
    let source = text(&fixture.session.info(), "id").to_owned();
    assert_eq!(
        text(
            &lock(&manager.get(&source).unwrap().inner).state.bug_reports[0],
            "phase"
        ),
        "submitted"
    );
    manager.shutdown().unwrap();
}

#[test]
fn hourly_budget_survives_completed_report_pruning_and_pending_work_resumes() {
    let backend = Backend::new();
    let fixture = Fixture::new(backend.clone(), 1);
    fixture.queue();
    assert!(fixture.service.wait_idle(Duration::from_secs(3)));
    let second = fixture.queue_request("ev lost another output");
    assert!(fixture.service.wait_idle(Duration::from_secs(1)));
    assert_eq!(text(&fixture.report(&second), "phase"), "queued");
    assert_eq!(backend.investigations.load(Ordering::Acquire), 1);
    {
        let mut queue = lock(&fixture.service.shared.queue);
        assert_eq!(queue.starts.len(), 1);
        queue.starts[0] = Instant::now()
            .checked_sub(Duration::from_secs(3601))
            .unwrap();
    }
    fixture.manager.resume_bug_reports().unwrap();
    assert!(fixture.service.wait_idle(Duration::from_secs(3)));
    assert_eq!(text(&fixture.report(&second), "phase"), "submitted");
    assert_eq!(backend.investigations.load(Ordering::Acquire), 2);
}

#[test]
fn deleting_source_removes_its_private_investigation_receipt() {
    let fixture = Fixture::new(Backend::new(), 10);
    let report = fixture.queue();
    assert!(fixture.service.wait_idle(Duration::from_secs(3)));
    let receipt = fixture
        .root
        .join("sessions/bug-reports")
        .join(format!("{report}.jsonl"));
    assert!(receipt.exists());
    fixture.session.close("user").unwrap();
    let source = text(&fixture.session.info(), "id").to_owned();
    fixture.manager.delete(&source).unwrap();
    assert!(!receipt.exists());
}

#[test]
fn restart_retries_a_pending_source_when_its_writer_releases_the_journal() {
    restart_retries_a_pending_source(false);
}

#[test]
fn restart_retries_a_pending_source_when_its_summary_becomes_readable() {
    restart_retries_a_pending_source(true);
}

fn restart_retries_a_pending_source(summary_blocked: bool) {
    use std::os::unix::fs::PermissionsExt as _;

    let backend = Backend::new();
    let mut fixture = Fixture::new(backend, 0);
    let blocked = fixture.session.id();
    let blocked_report = fixture.queue();
    fixture.session.close("user").unwrap();
    let other = new_id();
    fixture.session = fixture
        .manager
        .create(
            &other,
            fixture.root.to_str().unwrap(),
            vec![],
            Settings {
                provider: "test".into(),
                model: "fixture".into(),
                permissions: "full-access".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    fixture.session.claim("user").unwrap();
    let other_report = fixture.queue();
    let mut config = (*fixture.manager.config).clone();
    let path = fixture.manager.path(&blocked);
    fixture.manager.shutdown().unwrap();

    let writer = (!summary_blocked).then(|| Journal::open(&path).unwrap());
    let permissions = std::fs::metadata(&path).unwrap().permissions();
    if summary_blocked {
        // force a reader open, not a hit on the kept startup summaries.
        std::fs::remove_file(fixture.root.join("sessions/.summaries.json")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::File::open(&path).is_ok() {
            // a privileged runner may be able to read it despite the mode.
            std::fs::set_permissions(&path, permissions).unwrap();
            return;
        }
    }
    let backend = Backend::new();
    let service = BugService::new(backend.clone());
    config.bugs = Some(service.clone());
    let manager = Manager::open(config).unwrap();
    manager.resume_bug_reports().unwrap();
    assert!(service.wait_idle(Duration::from_secs(3)));
    assert!(manager.loaded(&blocked).is_none());
    assert_eq!(lock(&backend.publications)[0].id, other_report);
    assert_eq!(lock(&backend.publications).len(), 1);

    assert!(lock(&manager.listing).last.take().is_some());
    drop(writer);
    if summary_blocked {
        std::fs::set_permissions(&path, permissions).unwrap();
        manager.resume_bug_reports().unwrap();
        assert!(manager.loaded(&blocked).is_none(), "retry is not due yet");
        let mut queue = lock(&service.shared.queue);
        *queue.pending_summaries.get_mut(&blocked).unwrap() = Instant::now()
            .checked_sub(service.shared.options.retry)
            .unwrap();
    }
    // the fake backend only remembers the last URL, not its report ID.
    *lock(&backend.found) = None;
    manager.resume_bug_reports().unwrap();
    assert!(service.wait_idle(Duration::from_secs(3)));
    assert_eq!(
        lock(&backend.publications).len(),
        2,
        "the blocked report was not retried"
    );
    assert_eq!(lock(&backend.publications)[1].id, blocked_report);
    assert_eq!(
        manager.loaded(&blocked).unwrap().info()["pending_bug_reports"],
        0
    );
    assert!(
        lock(&manager.listing).last.is_none(),
        "retried without a new listing"
    );
    assert!(lock(&service.shared.queue).pending_loads.is_empty());
    assert!(lock(&service.shared.queue).pending_summaries.is_empty());
    manager.resume_bug_reports().unwrap();
    assert!(service.wait_idle(Duration::from_secs(3)));
    assert_eq!(lock(&backend.publications).len(), 2);
    manager.shutdown().unwrap();
}

#[cfg(unix)]
#[test]
fn journal_lookup_denied_by_an_ancestor_is_not_not_found() {
    use std::os::unix::fs::PermissionsExt as _;
    let fixture = Fixture::new(Backend::new(), 0);
    let dir = fixture.manager.config.directory.clone();
    let id = fixture.session.id();
    let original = std::fs::metadata(&dir).unwrap().permissions();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o600)).unwrap();
    let lookup = fixture.manager.path(&id).try_exists();
    let opened = fixture.manager.open_session(&id);
    std::fs::set_permissions(&dir, original).unwrap();
    if lookup.is_ok() {
        // a privileged runner can traverse the directory without search permission.
        return;
    }
    assert_eq!(
        lookup.unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert_eq!(opened.err().unwrap().code, ErrorCode::Unavailable);
    assert_eq!(
        fixture.manager.open_session(&new_id()).err().unwrap().code,
        ErrorCode::NotFound
    );
}

#[test]
fn restart_loads_only_sessions_with_pending_reports() {
    let backend = Backend::new();
    let mut fixture = Fixture::new(backend.clone(), 1);
    fixture.queue();
    assert!(fixture.service.wait_idle(Duration::from_secs(3)));
    let finished = text(&fixture.session.info(), "id").to_owned();
    assert_eq!(fixture.session.info()["pending_bug_reports"], 0);
    let settings = Settings {
        provider: "test".into(),
        model: "fixture".into(),
        permissions: "full-access".into(),
        ..Default::default()
    };
    let cwd = fixture.root.to_str().unwrap().to_owned();
    let plain = new_id();
    fixture
        .manager
        .create(&plain, &cwd, vec![], settings.clone(), None)
        .unwrap();
    let pending = new_id();
    fixture.session = fixture
        .manager
        .create(&pending, &cwd, vec![], settings, None)
        .unwrap();
    fixture.session.claim("user").unwrap();
    // the hourly budget is spent, so this report stays queued.
    fixture.queue();
    assert!(fixture.service.wait_idle(Duration::from_secs(1)));
    assert_eq!(fixture.session.info()["pending_bug_reports"], 1);
    let mut config = (*fixture.manager.config).clone();
    fixture.manager.shutdown().unwrap();
    for kept in [true, false] {
        if !kept {
            // without kept summaries the scan folds the journals instead.
            std::fs::remove_file(fixture.root.join("sessions/.summaries.json")).unwrap();
        }
        let service = BugService::with_options(
            backend.clone(),
            BugOptions {
                hourly_budget: 0,
                ..Default::default()
            },
        );
        config.bugs = Some(service.clone());
        let manager = Manager::open(config.clone()).unwrap();
        manager.resume_bug_reports().unwrap();
        let loaded: Vec<_> = lock(&manager.sessions).keys().cloned().collect();
        assert_eq!(
            loaded,
            std::slice::from_ref(&pending),
            "kept summaries: {kept}"
        );
        assert!(lock(&service.shared.queue).known.contains_key(&pending));
        assert!(!lock(&service.shared.queue).known.contains_key(&finished));
        manager.shutdown().unwrap();
    }
    std::fs::remove_dir_all(&fixture.root).unwrap();
}

#[test]
fn report_marker_listing_walks_issues_and_rejects_partial_pages() {
    let root = std::env::temp_dir().join(format!("ev-gh-listing-{}", new_id()));
    std::fs::create_dir(&root).unwrap();
    let id = "a".repeat(32);
    let page = |body: &str, has_next, cursor| {
        json!({"data":{"repository":{"issues":{"nodes":[{
            "body":body,"url":"https://github.com/cirocosta/ev/issues/42"
        }],"pageInfo":{"hasNextPage":has_next,"endCursor":cursor}}}}})
    };
    std::fs::write(
        root.join("first"),
        page("other", true, "second").to_string(),
    )
    .unwrap();
    let old_rest: Vec<_> = (0..50)
        .map(|_| json!({"pull_request":{},"body":"PR"}))
        .collect();
    std::fs::write(root.join("old-rest"), json!(old_rest).to_string()).unwrap();
    let second = root.join("second");
    let command = github::fixture_command(
        &root,
        r#"#!/bin/sh
if [ "$1 $2 $3 $4 $5 $6" = 'api --hostname github.com --method GET repos/cirocosta/ev/issues' ]; then
    cat ../old-rest
    exit 0
fi
[ "$1 $2 $3 $4 $5 $6 $7" = 'api --hostname github.com --method POST graphql --input' ] || exit 11
grep -Fq 'issues(first: $first, after: $after,' "$8" || exit 12
grep -Fq 'pullRequests' "$8" && exit 13
case "$(cat "$8")" in
    *'"after":null'*) cat ../first ;;
    *'"after":"second"'*)
        [ "$(cat ../second)" != "exit 15" ] || exit 15
        cat ../second ;;
    *) exit 14 ;;
esac
"#,
    );
    let github =
        GitHub::new(root.join("private"), std::env::vars().collect()).with_command(command);
    let cancel = AtomicBool::new(false);
    std::fs::write(
        &second,
        page(&format!("<!-- ev-report:{id} -->"), false, "last").to_string(),
    )
    .unwrap();
    assert_eq!(
        github.find(&id, &cancel).unwrap().as_deref(),
        Some("https://github.com/cirocosta/ev/issues/42")
    );

    std::fs::write(&second, page("other", false, "last").to_string()).unwrap();
    assert_eq!(github.find(&id, &cancel).unwrap(), None);

    let mut partial = page("other", false, "last");
    partial["errors"] = json!([{"message":"partial response"}]);
    for invalid in [
        partial,
        json!({"data":{"repository":null}}),
        page("other", true, "second"),
    ] {
        std::fs::write(&second, invalid.to_string()).unwrap();
        assert!(github.find(&id, &cancel).is_err());
    }
    std::fs::write(&second, "exit 15").unwrap();
    assert!(github.find(&id, &cancel).is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn ready_report_with_existing_marker_reconciles_without_another_post() {
    let backend = Backend::new();
    *lock(&backend.found) = Some("https://github.com/cirocosta/ev/issues/42".into());
    let fixture = Fixture::new(backend.clone(), 10);
    let id = fixture.queue();
    assert!(fixture.service.wait_idle(Duration::from_secs(3)));
    assert_eq!(text(&fixture.report(&id), "phase"), "submitted");
    assert!(lock(&backend.publications).is_empty());
}

#[test]
fn report_marker_retries_large_pages_at_the_same_cursor() {
    let root = std::env::temp_dir().join(format!("ev-gh-large-page-{}", new_id()));
    std::fs::create_dir(&root).unwrap();
    let id = "a".repeat(32);
    let page = |body: &str, has_next, cursor| {
        json!({"data":{"repository":{"issues":{"nodes":[{
            "body":body,"url":"https://github.com/cirocosta/ev/issues/42"
        }],"pageInfo":{"hasNextPage":has_next,"endCursor":cursor}}}}})
    };
    for (name, value) in [
        ("first", page("other", true, "second")),
        ("second", page("other", true, "third")),
        ("third", page(&format!("<!-- ev-report:{id} -->"), false, "last")),
    ] {
        std::fs::write(root.join(name), value.to_string()).unwrap();
    }
    let mut oversized = page("other", true, "third");
    oversized["data"]["repository"]["issues"]["nodes"] = json!(
        (0..50)
            .map(|_| json!({
                "body": "\0".repeat(32 << 10),
                "url": "https://github.com/cirocosta/ev/issues/21"
            }))
            .collect::<Vec<_>>()
    );
    let oversized = oversized.to_string();
    assert!(oversized.len() > 8 << 20);
    std::fs::write(root.join("oversized"), oversized).unwrap();
    let command = github::fixture_command(
        &root,
        r#"#!/bin/sh
[ "$1 $2 $3 $4 $5 $6 $7" = 'api --hostname github.com --method POST graphql --input' ] || exit 11
if grep -Fq '"after":null' "$8"; then
    echo initial >> ../calls
    cat ../first
elif grep -Fq '"after":"second"' "$8"; then
    if grep -Fq '"first":25' "$8" && [ ! -f ../always-big ]; then
        echo second-small >> ../calls
        cat ../second
    else
        echo second-overflow >> ../calls
        cat ../oversized
    fi
elif grep -Fq '"after":"third"' "$8"; then
    grep -Fq '"first":25' "$8" || exit 12
    echo third-small >> ../calls
    cat ../third
else
    exit 13
fi
"#,
    );
    let github =
        GitHub::new(root.join("private"), std::env::vars().collect()).with_command(command);
    let cancel = AtomicBool::new(false);
    assert_eq!(
        github.find(&id, &cancel).unwrap().as_deref(),
        Some("https://github.com/cirocosta/ev/issues/42")
    );
    assert_eq!(
        std::fs::read_to_string(root.join("calls")).unwrap(),
        "initial\nsecond-overflow\nsecond-small\nthird-small\n"
    );

    std::fs::write(root.join("always-big"), "").unwrap();
    std::fs::remove_file(root.join("calls")).unwrap();
    assert!(github.find(&id, &cancel).is_err());
    let calls = std::fs::read_to_string(root.join("calls")).unwrap();
    assert_eq!(calls.matches("second-overflow\n").count(), 6);
    assert!(!calls.contains("third-small"));
    std::fs::remove_dir_all(root).unwrap();
}
