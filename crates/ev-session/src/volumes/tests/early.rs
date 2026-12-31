//! Sessions recorded before their sources are resolved.
use super::*;
use crate::tests::Script;
use ev_protocol::model::Message;

const BRANCH: &str = "Resolving Git source app";

fn scripted() -> (Fixture, Script) {
    let mut fixture = Fixture::new();
    let script = Script::default();
    script.reply(Message {
        role: "assistant".into(),
        text: "done".into(),
        ..Message::default()
    });
    reopen(&mut fixture, &script);
    (fixture, script)
}

fn reopen(fixture: &mut Fixture, script: &Script) {
    fixture.manager.shutdown().unwrap();
    let old = &fixture.manager.config;
    let mut config = Config::new(old.directory.clone());
    config.user_home.clone_from(&old.user_home);
    config.config_directory.clone_from(&old.config_directory);
    config.provider = old.provider.clone();
    config.runtime = Some(Arc::new(script.clone()));
    fixture.manager = Manager::open(config).unwrap();
}

/// Starts early, running `recorded` between the record and the sources.
fn start(
    fixture: &Fixture,
    id: &str,
    inputs: &Value,
    cancel: &CancellationToken,
    progress: &(dyn Fn(&str) + Sync),
    recorded: &dyn Fn(&Arc<Session>),
) -> Result<Arc<Session>> {
    fixture.manager.create_volumes_early(
        json!({"id":id,"inputs":inputs,"settings":{"provider":"codex","model":"test-model"}}),
        Vec::new(),
        cancel,
        progress,
        recorded,
    )
}

fn say(session: &Arc<Session>, words: &str) {
    let input = json!({"id":new_id(),"mode":"queue","text":words});
    session
        .submit("client", serde_json::from_value(input).unwrap())
        .unwrap();
}

fn app(fixture: &Fixture, branch: &str) -> Value {
    json!([{"name":"app","repository":fixture.source,"branch":branch}])
}

fn failed_checkout(fixture: &Fixture, repository: &Path) -> Arc<Session> {
    let id = new_id();
    let inputs = json!([{"name":"app","repository":repository,"branch":"missing"}]);
    let cancel = CancellationToken::new();
    assert!(start(fixture, &id, &inputs, &cancel, &|_| {}, &|_| {}).is_err());
    fixture.manager.get(&id).unwrap()
}

#[test]
fn delete_keeps_an_upload_beside_a_failed_checkout() {
    let fixture = Fixture::new();
    let session = failed_checkout(&fixture, &fixture.source);
    let upload = fixture
        .manager
        .volume_store()
        .unwrap()
        .create(&Spec {
            handle: header(&session).handle,
            labels: BTreeMap::from([("origin".into(), "upload".into())]),
        })
        .unwrap();
    fs::write(upload.path.join("keep"), "unrelated").unwrap();
    let error = pending_archive(&fixture, &session);
    assert!(!error.message.contains("Delete the session"), "{error}");
    assert!(fixture.manager.delete(&session.id()).is_err());
    assert_eq!(
        fs::read_to_string(upload.path.join("keep")).unwrap(),
        "unrelated"
    );
    assert!(lock(&session.inner).state.delete.is_none());
}

#[test]
fn delete_waits_for_a_session_preparing_from_the_retained_checkout() {
    let fixture = Fixture::new();
    let session = interrupted_workspace(&fixture);
    let source = cwd(&session).join("app");
    let other = failed_checkout(&fixture, &source);
    let reader = other.id();
    assert!(
        pending_archive(&fixture, &session)
            .message
            .contains(&reader)
    );
    let error = fixture.manager.delete(&session.id()).unwrap_err();
    assert!(error.message.contains(&reader), "{error}");
    assert!(lock(&session.inner).state.delete.is_none());
    assert!(source.exists());
    fixture.close(&other);
    fixture.manager.delete(&session.id()).unwrap();
    assert!(!source.exists());
}

fn kinds(session: &Session) -> Vec<String> {
    lock(&session.inner)
        .journal
        .records(0)
        .map(|event| text(&event, "type").to_owned())
        .collect()
}

fn settle(session: &Session, done: impl Fn(&crate::Inner) -> bool) {
    let start = std::time::Instant::now();
    while !done(&lock(&session.inner)) {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "{:?}",
            kinds(session)
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn ended(owner: &crate::Inner) -> bool {
    owner.state.ended.is_some() && owner.cancel.is_none()
}

#[test]
fn input_queued_while_sources_resolve_runs_once_they_are_ready() {
    let (fixture, script) = scripted();
    let id = new_id();
    let session = start(
        &fixture,
        &id,
        &app(&fixture, "main"),
        &CancellationToken::new(),
        &|_| {},
        &|session| {
            assert_eq!(session.info()["provisioning"]["ready"], false);
            say(session, "count the files");
            assert_eq!(lock(&session.inner).state.queue().len(), 1);
        },
    )
    .unwrap();
    settle(&session, ended);
    let kinds = kinds(&session);
    assert_eq!(
        kinds[..5],
        [
            "session",
            "input",
            "workspace_sources",
            "workspace_ready",
            "turn.start"
        ]
    );
    let requests = script.requests();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0]
            .messages
            .iter()
            .any(|message| message.text.contains("count the files"))
    );
    assert_eq!(
        fs::read_to_string(cwd(&session).join("app/README")).unwrap(),
        "one\n"
    );
}

#[test]
fn a_restart_keeps_the_queue_and_goes_on_preparing() {
    let (mut fixture, script) = scripted();
    let id = new_id();
    let cancel = CancellationToken::new();
    let stopped = start(
        &fixture,
        &id,
        &app(&fixture, "main"),
        &cancel,
        &|step| {
            if step == BRANCH {
                cancel.cancel();
            }
        },
        &|session| say(session, "count the files"),
    );
    assert!(stopped.is_err());
    let session = fixture.manager.get(&id).unwrap();
    assert_eq!(
        kinds(&session),
        ["session", "input"],
        "a stopped server records no failure"
    );
    fixture
        .manager
        .set_labels(
            &id,
            ev_protocol::session_labels::SetLabels {
                request_id: new_id(),
                expected_incarnation: text(&session.info(), "incarnation").to_owned(),
                expected_revision: 0,
                labels: vec![ev_protocol::session_labels::Label::parse("project=app").unwrap()],
            },
        )
        .unwrap();
    drop(session);
    fixture.manager.shutdown().unwrap();
    let path = fixture.manager.path(&id);
    let journal = fs::read_to_string(&path).unwrap();
    reopen(&mut fixture, &script);
    // nobody opens it: a server goes on when it starts.
    fixture.manager.resume_preparations().unwrap();
    let session = fixture.manager.loaded(&id).unwrap();
    settle(&session, ended);
    assert_eq!(
        session.info()["labels"],
        json!([{"key":"project","value":"app"}])
    );
    assert!(fs::read_to_string(&path).unwrap().starts_with(&journal));
    assert!(!kinds(&session).contains(&"discard".to_owned()));
    assert_eq!(script.requests().len(), 1);
}

#[test]
fn a_restart_between_readiness_and_the_first_turn_keeps_the_queue() {
    let (mut fixture, script) = scripted();
    let id = new_id();
    let session = start(
        &fixture,
        &id,
        &app(&fixture, "main"),
        &CancellationToken::new(),
        &|_| {},
        &|_| {},
    )
    .unwrap();
    // recorded, but the server stopped before it could open the turn.
    {
        let mut owner = lock(&session.inner);
        let input = json!({"id":new_id(),"mode":"queue","text":"count the files"});
        session
            .append(&mut owner, "input", "input", input, AppendClass::Normal)
            .unwrap();
    }
    drop(session);
    reopen(&mut fixture, &script);
    let session = fixture.manager.get(&id).unwrap();
    settle(&session, ended);
    assert!(!kinds(&session).contains(&"discard".to_owned()));
}

#[test]
fn a_failed_source_keeps_the_queue_until_a_retry_succeeds() {
    let (fixture, script) = scripted();
    let id = new_id();
    let error = start(
        &fixture,
        &id,
        &app(&fixture, "later"),
        &CancellationToken::new(),
        &|_| {},
        &|session| say(session, "count the files"),
    )
    .err()
    .unwrap();
    assert_eq!(error.code, ErrorCode::Unavailable);
    let session = fixture.manager.get(&id).unwrap();
    let failure = lock(&session.inner).state.workspace_error().cloned();
    assert_eq!(text(&failure.unwrap(), "phase"), "sources");
    // more input after the failure must not cost what is queued.
    say(&session, "and the lines");
    assert_eq!(lock(&session.inner).state.queue().len(), 2);
    git(&fixture.source, &["branch", "later"]);
    fixture.manager.retry_preparation(&id).unwrap();
    settle(&session, |owner| owner.state.workspace_ready());
    settle(&session, ended);
    let kinds = kinds(&session);
    assert!(kinds.contains(&"workspace_retry".to_owned()));
    assert!(!kinds.contains(&"discard".to_owned()), "{kinds:?}");
    assert!(!script.requests().is_empty());
    fixture.manager.retry_preparation(&id).unwrap();
}

#[test]
fn a_retry_after_the_sources_resolved_keeps_their_commit() {
    let (fixture, _script) = scripted();
    let id = new_id();
    INTERRUPT_AFTER_PUBLISH.with(|flag| flag.set(true));
    let inputs = app(&fixture, "main");
    // the hook is of this thread, so the attempt it stops must be too.
    let cancel = CancellationToken::new();
    let first = start(&fixture, &id, &inputs, &cancel, &|_| {}, &|_| {});
    assert!(first.is_err());
    let session = fixture.manager.get(&id).unwrap();
    let pinned = header(&session).inputs[0].commit.clone();
    assert_eq!(pinned.len(), 40);
    fs::write(fixture.source.join("README"), "two\n").unwrap();
    git(&fixture.source, &["commit", "-qam", "two"]);
    fixture.manager.retry_preparation(&id).unwrap();
    settle(&session, |owner| owner.state.workspace_ready());
    assert_eq!(header(&session).inputs[0].commit, pinned);
    assert_eq!(
        fs::read_to_string(cwd(&session).join("app/README")).unwrap(),
        "one\n"
    );
}

#[test]
fn closing_stops_a_preparation_instead_of_waiting_for_it() {
    let (fixture, _script) = scripted();
    let id = new_id();
    let (entered, preparing) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let manager = fixture.manager.clone();
            start(
                &fixture,
                &id,
                &app(&fixture, "main"),
                &CancellationToken::new(),
                &|step| {
                    if step == BRANCH {
                        let session = manager.loaded(&id).unwrap();
                        let cancel = lock(&session.inner).preparing.clone().unwrap();
                        entered.send(()).unwrap();
                        let start = std::time::Instant::now();
                        while !cancel.is_cancelled() {
                            assert!(start.elapsed() < Duration::from_secs(20));
                            std::thread::sleep(Duration::from_millis(1));
                        }
                    }
                },
                &|session| say(session, "never runs"),
            )
            .is_err()
        });
        preparing.recv_timeout(Duration::from_secs(20)).unwrap();
        let session = fixture.manager.get(&id).unwrap();
        fixture.close(&session);
        assert!(lock(&session.inner).state.closed);
        assert!(worker.join().unwrap());
    });
}

#[test]
fn plan_mode_is_admitted_and_a_shell_command_refused_while_preparing() {
    let (fixture, _script) = scripted();
    let id = new_id();
    start(
        &fixture,
        &id,
        &app(&fixture, "main"),
        &CancellationToken::new(),
        &|_| {},
        &|session| {
            session.planning("client", true).unwrap();
            let owner = lock(&session.inner);
            assert!(owner.state.view.planning_selected());
            assert!(Session::check_human_shell_ready(&owner).is_err());
        },
    )
    .unwrap();
}

#[test]
fn a_wrong_local_source_records_no_session() {
    let (fixture, _script) = scripted();
    let id = new_id();
    let mut inputs = app(&fixture, "main");
    let missing = json!({"name":"notes","directory":fixture.root.join("missing")});
    inputs.as_array_mut().unwrap().push(missing);
    let result = start(
        &fixture,
        &id,
        &inputs,
        &CancellationToken::new(),
        &|_| {},
        &|_| panic!("recorded"),
    );
    assert!(result.is_err());
    assert!(!fixture.manager.path(&id).exists());
}
