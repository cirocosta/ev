use super::*;
use ev_protocol::command::ShellCommand;

#[derive(Default)]
struct NoModel(std::sync::atomic::AtomicUsize);
impl RuntimeFactory for NoModel {
    fn provider(&self, _settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Err(Error::Protocol(
            "direct shell should not construct a provider".into(),
        ))
    }
}

#[test]
fn stale_shell_incarnation_has_no_effect() {
    let model = Arc::new(NoModel::default());
    let (root, manager, session) = fixture_with(model.clone());
    let before = session.events();
    let error = session
        .submit_shell(
            "owner",
            ShellCommand {
                id: new_id(),
                command: "printf x >> ran".into(),
                expected_incarnation: Some("previous-life".into()),
            },
        )
        .unwrap_err();
    assert_eq!(error.reason, Some("session_incarnation_mismatch"));
    assert_eq!(session.events(), before);
    assert!(!root.join("ran").exists());
    assert_eq!(model.0.load(Ordering::Acquire), 0);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn explicit_shell_is_model_free_scoped_and_replay_safe() {
    let root = std::env::temp_dir().join(format!("ev-human-shell-test-{}", new_id()));
    let cwd = root.join("workspace");
    fs::create_dir_all(&cwd).unwrap();
    let cwd = cwd.canonicalize().unwrap();
    let model = Arc::new(NoModel::default());
    let mut config = private_config(root.join("sessions"));
    Arc::get_mut(&mut config.provider).unwrap().environment =
        BTreeMap::from([("EV_MODEL_ONLY".into(), "credential-fixture".into())]);
    config.runtime = Some(model.clone());
    let manager = Manager::open(config.clone()).unwrap();
    let session_id = new_id();
    let session = manager
        .create(
            &session_id,
            cwd.to_str().unwrap(),
            vec!["PATH=/usr/bin:/bin".into(), "EV_SHELL_SCOPE=fixture".into()],
            settings_for_test(),
            None,
        )
        .unwrap();
    session.claim("owner").unwrap();
    let observed_before = lock(&session.inner).state.view.source_seq();
    let shell = ShellCommand {
        id:new_id(),
        command:"printf '%s|%s|%s\n' \"$PWD\" \"$EV_SHELL_SCOPE\" \"${EV_MODEL_ONLY-unset}\"; printf x >> ran; exit 7".into(),
        expected_incarnation: None,
    };
    assert!(session.submit_shell("observer", shell.clone()).is_err());
    session.submit_shell("owner", shell.clone()).unwrap();
    session.submit_shell("owner", shell.clone()).unwrap();
    done(&session);
    let events = session.events();
    assert_eq!(
        events.iter().filter(|e| e["type"] == "turn.start").count(),
        1
    );
    assert!(events.iter().any(|e| e["input"]["id"] == shell.id
        && e["input"]["from"] == ev_protocol::INPUT_FROM_HUMAN_SHELL));
    assert!(events.iter().any(|e| {
        let msg = &e["message"];
        msg["human_shell"] == true
            && msg["role"] == "tool"
            && msg["facts"]["shell"]["exit_code"] == 7
            && msg["text"]
                .as_str()
                .unwrap()
                .contains(&format!("{}|fixture|unset", cwd.display()))
    }));
    assert_eq!(model.0.load(Ordering::Acquire), 0);
    assert_eq!(lock(&session.inner).state.messages(), []);
    assert_eq!(
        lock(&session.inner).state.view.source_seq(),
        observed_before
    );
    let mut transcript = ev_protocol::Transcript::default();
    for event in events {
        transcript.push(&serde_json::from_value(event).unwrap());
    }
    let turn = transcript
        .entries
        .iter()
        .find_map(|entry| match entry {
            ev_protocol::Entry::Turn(turn) => Some(turn),
            _ => None,
        })
        .unwrap();
    assert!(turn.is_human_shell());
    assert_eq!(turn.calls, [] as [ev_protocol::Response; 0]);
    assert!(turn.items.iter().any(|item| matches!(
        item, ev_protocol::Item::Tool(tool) if tool.human_shell && tool.result.is_some()
    )));
    let mut conflicting = shell.clone();
    conflicting.command = "true".into();
    assert!(session.submit_shell("owner", conflicting).is_err());
    assert!(
        session
            .submit(
                "owner",
                Input {
                    id: shell.id.clone(),
                    text: shell.command.clone(),
                    mode: "queue".into(),
                    ..Input::default()
                }
            )
            .is_err()
    );
    assert_eq!(fs::read(cwd.join("ran")).unwrap(), b"x");
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    let manager = Manager::open(config).unwrap();
    let session = manager.get(&session_id).unwrap();
    session.submit_shell("owner", shell).unwrap();
    assert_eq!(fs::read(cwd.join("ran")).unwrap(), b"x");
    assert_eq!(lock(&session.inner).state.messages(), []);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn shell_can_start_as_soon_as_an_idle_model_or_shell_turn_ends() {
    let (root, manager, session) = fixture(&Script::default());
    let events = session.subscribe(0).unwrap();
    session.submit("owner", input("go")).unwrap();
    for previous_was_shell in [false, true] {
        loop {
            let event = events
                .receiver
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            if event["type"] == "turn.end" {
                assert_eq!(event["turn_end"]["human_shell"] == true, previous_was_shell);
                break;
            }
        }
        // submit directly from the published event, without waiting for idle again.
        session
            .submit_shell(
                "owner",
                ShellCommand {
                    id: new_id(),
                    command: "true".into(),
                    expected_incarnation: None,
                },
            )
            .unwrap();
    }
    wait(|| kinds(&session.events(), "turn.end") == 3);
    drop(events);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_interrupted_shell_only_hands_off_queued_input_after_a_durable_end() {
    for fail in [false, true] {
        let script = Script::default();
        script.release.store(false, Ordering::Release);
        let (root, manager, session) = fixture(&script);
        session
            .submit_shell(
                "owner",
                ShellCommand {
                    id: new_id(),
                    command: "sleep 30".into(),
                    expected_incarnation: None,
                },
            )
            .unwrap();
        let cancel = lock(&session.inner).cancel.clone().unwrap();
        let queued = Input {
            mode: "queue".into(),
            ..input("next")
        };
        session.submit("owner", queued.clone()).unwrap();
        if fail {
            lock(&session.inner).journal.fail_sync_for("turn.end");
        }
        session.interrupt("owner", "").unwrap();
        if fail {
            wait(|| lock(&session.inner).cancel.is_none());
            let owner = lock(&session.inner);
            assert!(owner.broken.is_some());
            assert_eq!(owner.state.queue()[0].id, queued.id);
            assert!(script.requests().is_empty());
        } else {
            wait(|| !script.requests().is_empty());
            let next = lock(&session.inner).cancel.clone().unwrap();
            assert!(!Arc::ptr_eq(&cancel, &next));
            assert!(!next.load(Ordering::Acquire));
            script.release.store(true, Ordering::Release);
            wait_for_input_turn(&session, &queued.id);
            assert_eq!(script.requests().len(), 1);
        }
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn interrupt_stops_only_the_owned_shell_and_busy_rejects_a_second_command() {
    let (root, manager, session) = fixture(&Script::default());
    let other = session.toolset().execute(
        &ToolCall {
            id: "unrelated".into(),
            name: "shell".into(),
            arguments: json!({"command":"sleep 30","yield_ms":0}),
        },
        &AtomicBool::new(false),
    );
    assert!(!other.failed);
    let other = &other.facts.as_ref().unwrap().shell.as_ref().unwrap().id;
    let shell = ShellCommand {
        id: new_id(),
        command: "printf started; sleep 30".into(),
        expected_incarnation: None,
    };
    session.submit_shell("owner", shell.clone()).unwrap();
    wait(|| {
        session.events().iter().any(|e| {
            e["shell_lifecycle"]["phase"] == "started"
                && e["shell_lifecycle"]["call_id"] == format!("human-shell-{}", shell.id)
        })
    });
    assert!(
        session
            .submit_shell(
                "owner",
                ShellCommand {
                    id: new_id(),
                    command: "true".into(),
                    expected_incarnation: None,
                }
            )
            .is_err()
    );
    assert!(
        session
            .submit("owner", input("do not silently lose this text"))
            .is_err()
    );
    assert!(session.interrupt("owner", &new_id()).is_err());
    let turn = lock(&session.inner).state.turn.clone().unwrap();
    session.interrupt("owner", &turn).unwrap();
    done(&session);
    wait(|| {
        session
            .shells()
            .iter()
            .all(|p| p.id == *other || !p.running)
    });
    assert!(session.shells().iter().any(|p| p.id == *other && p.running));
    let events = session.events();
    assert!(
        events
            .iter()
            .any(|e| e["turn_end"]["status"] == "interrupted")
    );
    assert!(
        events
            .iter()
            .any(|e| e["shell_lifecycle"]["phase"] == "stop_requested")
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn plan_and_read_only_refuse_before_recording_a_command() {
    let shell = || ShellCommand {
        id: new_id(),
        command: "true".into(),
        expected_incarnation: None,
    };
    let (root, manager, session) = fixture(&Script::default());
    session.planning("owner", true).unwrap();
    assert!(
        session
            .submit_shell("owner", shell())
            .unwrap_err()
            .to_string()
            .contains("Plan mode")
    );
    assert!(!session.events().iter().any(|e| e["type"] == "turn.start"));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
    let settings = Settings {
        permissions: ev_protocol::PERMISSIONS_READ_ONLY.into(),
        ..settings_for_test()
    };
    let (root, manager, session) = fixture_as(Arc::new(Script::default()), settings);
    assert!(
        session
            .submit_shell("owner", shell())
            .unwrap_err()
            .to_string()
            .contains("read-only")
    );
    assert!(!session.events().iter().any(|e| e["type"] == "turn.start"));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn uncertain_opening_repairs_to_unknown_without_launch_or_provider() {
    let model = Arc::new(NoModel::default());
    let (root, manager, session) = fixture_with(model.clone());
    let shell = ShellCommand {
        id: new_id(),
        command: "printf x >> ran".into(),
        expected_incarnation: None,
    };
    lock(&session.inner).journal.fail_next_sync();
    assert!(session.submit_shell("owner", shell.clone()).is_err());
    assert!(!root.join("ran").exists());
    session.submit_shell("owner", shell.clone()).unwrap();
    assert!(!root.join("ran").exists());
    let events = session.events();
    assert_eq!(
        events.iter().filter(|e| e["type"] == "turn.start").count(),
        1
    );
    assert!(events.iter().any(|e| e["turn_end"]["status"] == "error"));
    assert!(events.iter().any(|e| {
        e["message"]["human_shell"] == true
            && e["message"]["text"]
                .as_str()
                .is_some_and(|text| text.contains("outcome is unknown"))
    }));
    assert_eq!(model.0.load(Ordering::Acquire), 0);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_incomplete_shell_receipt_never_acknowledges_a_retry() {
    let model = Arc::new(NoModel::default());
    let (root, manager, session) = fixture_with(model.clone());
    let shell = ShellCommand {
        id: new_id(),
        command: "printf x >> ran".into(),
        expected_incarnation: None,
    };
    {
        let mut owner = lock(&session.inner);
        let receipt = Session::next_event(
            &owner,
            "input",
            "input",
            json!({"id":shell.id,"text":shell.command,"mode":"queue",
                "from":ev_protocol::INPUT_FROM_HUMAN_SHELL}),
        );
        // leave room for the receipt and timestamp variation, but no turn start
        owner.journal.size =
            journal::MAX_LOG_BYTES - journal::encode(&receipt).unwrap().len() as u64 - 24;
    }
    assert!(
        session
            .submit_shell("owner", shell.clone())
            .unwrap_err()
            .to_string()
            .contains("size limit")
    );
    let events = session.events();
    assert_eq!(
        events
            .iter()
            .filter(|e| e["input"]["id"] == shell.id)
            .count(),
        1
    );
    assert!(!events.iter().any(|e| e["type"] == "turn.start"));
    assert!(!root.join("ran").exists());

    assert!(
        session
            .submit_shell("owner", shell)
            .unwrap_err()
            .to_string()
            .contains("could not be started safely")
    );
    assert_eq!(session.events().len(), events.len());
    assert!(!root.join("ran").exists());
    assert_eq!(model.0.load(Ordering::Acquire), 0);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn recovery_retires_a_partial_shell_receipt_without_advancing_source() {
    let model = Arc::new(NoModel::default());
    let (root, manager, session) = fixture_with(model.clone());
    let receipt = new_id();
    {
        let mut owner = lock(&session.inner);
        let source = owner.state.view.source_seq();
        session
            .append(
                &mut owner,
                "input",
                "input",
                json!({"id":receipt,"text":"printf x >> ran","mode":"queue",
                "from":ev_protocol::INPUT_FROM_HUMAN_SHELL}),
                AppendClass::Normal,
            )
            .unwrap();
        session.recover(&mut owner).unwrap();
        assert_eq!(owner.state.queue(), []);
        assert_eq!(owner.state.view.source_seq(), source);
    }
    assert!(
        session
            .events()
            .iter()
            .any(|e| e["discard"]["input"] == receipt
                && e["discard"]["reason"] == ev_protocol::HUMAN_SHELL_UNSTARTED)
    );
    assert!(!root.join("ran").exists());
    assert_eq!(model.0.load(Ordering::Acquire), 0);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
