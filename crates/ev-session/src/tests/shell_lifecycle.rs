use super::*;

fn shell(session: &Arc<Session>, command: &str) -> ev_tools::ToolResult {
    session.toolset().execute(
        &ToolCall {
            id: "launch".into(),
            name: "shell".into(),
            arguments: json!({"command":command,"yield_ms":0}),
        },
        &AtomicBool::new(false),
    )
}

#[test]
fn shell_lifecycle_persists_exit_without_poll_and_shutdown_joins_publishers() {
    let (_root, manager, session) = fixture(&Script::new(vec![]));
    assert!(!shell(&session, "exit 7").failed);
    wait(|| {
        lock(&session.inner)
            .state
            .view
            .shell_processes
            .get("sh1")
            .is_some_and(|p| p.end.is_some())
    });
    let process = lock(&session.inner).state.view.shell_processes["sh1"].clone();
    assert_eq!(process.call_id, "launch");
    assert!(matches!(
        process.end,
        Some(ev_protocol::ShellEnd::Exited { exit_code: 7, .. })
    ));
    assert!(!shell(&session, "sleep 30").failed);
    manager.shutdown().unwrap();
    let owner = lock(&session.inner);
    let process = &owner.state.view.shell_processes["sh2"];
    assert_eq!(process.stop_requests.len(), 1);
    assert!(
        matches!(process.end, Some(ev_protocol::ShellEnd::Exited { exit_code, .. }) if exit_code < 0)
    );
    assert!(!owner.journal.pending());
}

#[test]
fn shutdown_gives_the_commands_of_all_sessions_the_same_time_to_end() {
    let (root, manager, first) = fixture(&Script::new(vec![]));
    let mut sessions = vec![first];
    for _ in 0..2 {
        let cwd = root.to_str().unwrap();
        let environment = vec!["PATH=/usr/bin:/bin".into()];
        let session = manager.create(&new_id(), cwd, environment, settings_for_test(), None);
        sessions.push(session.unwrap());
    }
    // each command ends once all three were told to.
    for (n, session) in sessions.iter().enumerate() {
        let command = format!(
            "trap ': >told{n}; until [ -e told0 -a -e told1 -a -e told2 ]; do sleep 0.01; done; \
             : >ended{n}; exit' TERM; : >up{n}; while :; do sleep 0.01; done"
        );
        assert!(!shell(session, &command).failed);
        wait(|| root.join(format!("up{n}")).exists());
    }
    manager.shutdown().unwrap();
    for n in 0..3 {
        assert!(root.join(format!("ended{n}")).exists(), "{n}");
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn shell_lifecycle_recovery_marks_idle_history_unknown_and_reserves_its_id() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let id = text(&session.info(), "id").to_owned();
    session
        .append(
            &mut lock(&session.inner),
            ev_protocol::TYPE_SHELL_LIFECYCLE,
            "shell_lifecycle",
            json!({"id":"sh40","time":now(),"phase":"started",
            "call_id":"interrupted","command":"sleep 30","cwd":"/","pid":1}),
            AppendClass::Finalization,
        )
        .unwrap();
    assert!(!crate::unload::settled(&lock(&session.inner).state));
    // no runtime process: the durable start simulates a crash before a result.
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    let manager = Manager::open(private_config(root.join("sessions"))).unwrap();
    let session = manager.get(&id).unwrap();
    let process = lock(&session.inner).state.view.shell_processes["sh40"].clone();
    assert!(matches!(
        process.end,
        Some(ev_protocol::ShellEnd::TrackingLost { .. })
    ));
    let result = shell(&session, "true");
    assert!(!result.failed, "{}", result.text);
    let observation: Value = serde_json::from_str(&result.text).unwrap();
    assert_eq!(observation["id"], "sh41");
    manager.shutdown().unwrap();
}

#[test]
fn shell_lifecycle_start_journal_failure_cleans_process_without_deadlock() {
    let (_root, manager, session) = fixture(&Script::new(vec![]));
    lock(&session.inner).journal.fail_next_sync();
    let result = shell(&session, "sleep 30");
    assert!(result.failed);
    assert!(
        result.text.contains("effects may have occurred"),
        "{}",
        result.text
    );
    assert!(session.shells().iter().all(|p| !p.running));
    assert!(lock(&session.inner).broken.is_some());
    let _ = manager.shutdown();
}

#[test]
fn shell_lifecycle_stop_after_leader_exit_still_cleans_descendants() {
    let (_root, manager, session) = fixture(&Script::new(vec![]));
    assert!(!shell(&session, "sleep 30 & exit 0").failed);
    wait(|| {
        lock(&session.inner)
            .state
            .view
            .shell_processes
            .get("sh1")
            .is_some_and(|p| p.end.is_some())
    });
    let result = session.toolset().execute(
        &ToolCall {
            id: "stop".into(),
            name: "shell".into(),
            arguments: json!({"action":"stop","id":"sh1","force":true}),
        },
        &AtomicBool::new(false),
    );
    assert!(!result.failed, "{}", result.text);
    let process = lock(&session.inner).state.view.shell_processes["sh1"].clone();
    let Some(ev_protocol::ShellEnd::Exited {
        time, exit_code: 0, ..
    }) = process.end
    else {
        panic!()
    };
    assert!(process.stop_requests[0].time >= time);
    manager.shutdown().unwrap();
}

#[test]
fn shell_lifecycle_shutdown_keeps_journal_writer_lock_through_cleanup() {
    struct Probe {
        path: PathBuf,
        locked: Arc<AtomicBool>,
    }
    impl ev_tools::ToolExtension for Probe {
        fn specs(&self) -> Vec<ev_protocol::model::ToolSpec> {
            vec![]
        }
        fn effect(&self, _: &ToolCall) -> Option<ev_tools::Result<Option<String>>> {
            None
        }
        fn execute(&self, _: &ToolCall, _: &AtomicBool) -> Option<ev_tools::ToolResult> {
            None
        }
        fn close(&self) {
            self.locked
                .store(Journal::open(&self.path).is_err(), Ordering::Release);
        }
    }
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let locked = Arc::new(AtomicBool::new(false));
    let tools = ev_tools::ToolSet::new(root, BTreeMap::new()).with_extension(Arc::new(Probe {
        path: manager.path(text(&session.info(), "id")),
        locked: locked.clone(),
    }));
    assert!(session.tools.set(Arc::new(tools)).is_ok());
    manager.shutdown().unwrap();
    assert!(
        locked.load(Ordering::Acquire),
        "shutdown unlocked the journal before cleanup finished"
    );
}

#[test]
fn shell_lifecycle_starts_cannot_spend_finalization_headroom() {
    let (_root, manager, session) = fixture(&Script::new(vec![]));
    lock(&session.inner).journal.size = crate::journal::MAX_LOG_BYTES;
    let result = shell(&session, "sleep 30");
    assert!(result.failed, "a start consumed cleanup headroom");
    assert!(lock(&session.inner).state.view.shell_processes.is_empty());
    assert!(session.shells().iter().all(|process| !process.running));
    let _ = manager.shutdown();
}

#[test]
fn shell_lifecycle_terminal_capacity_rejection_fences_without_pending_write() {
    let (_root, manager, session) = fixture(&Script::new(vec![]));
    assert!(!shell(&session, "sleep 0.1").failed);
    lock(&session.inner).journal.size =
        crate::journal::MAX_LOG_BYTES + crate::journal::ENDING_HEADROOM;
    wait(|| session.shells().iter().all(|process| !process.running));
    let owner = lock(&session.inner);
    assert!(!owner.journal.pending());
    assert!(
        owner.broken.is_some(),
        "terminal admission failure did not fence the session"
    );
    assert!(owner.state.view.shell_processes["sh1"].end.is_none());
    drop(owner);
    let _ = manager.shutdown();
}

/// Repair a session's failed journal, as its next message does.
fn repair(session: &Session) {
    session.repair_storage(&mut lock(&session.inner)).unwrap();
}

#[test]
fn a_shell_that_exits_while_the_journal_is_broken_is_recorded_by_the_repair() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    for code in [7, 0] {
        let command = format!("until [ -e gate ]; do sleep 0.01; done; exit {code}");
        assert!(!shell(&session, &command).failed);
    }
    lock(&session.inner).journal.fail_next_sync();
    let hello = input("hello");
    session.submit("client", hello.clone()).unwrap_err();
    fs::write(root.join("gate"), "").unwrap();
    wait(|| session.running_shells() == 0);
    // the repair itself can fail, and is tried again.
    lock(&session.inner)
        .journal
        .fail_sync_for("shell.lifecycle");
    session
        .repair_storage(&mut lock(&session.inner))
        .unwrap_err();
    wait(|| lock(&session.inner).cancel.is_none());
    repair(&session);
    assert!(input_turn_end(&session.events(), &hello.id).is_some());
    let owner = lock(&session.inner);
    let end = |id: &str| owner.state.view.shell_processes[id].end.clone();
    assert!(matches!(
        end("sh1"),
        Some(ev_protocol::ShellEnd::Exited { exit_code: 7, .. })
    ));
    assert!(matches!(
        end("sh2"),
        Some(ev_protocol::ShellEnd::Exited { exit_code: 0, .. })
    ));
    drop(owner);
    manager.shutdown().unwrap();
}

#[test]
fn a_shell_whose_start_was_uncertain_ends_with_the_repair() {
    let (_root, manager, session) = fixture(&Script::new(vec![]));
    lock(&session.inner).journal.fail_next_sync();
    assert!(shell(&session, "sleep 30").failed);
    assert_eq!(session.running_shells(), 0);
    // the repair makes the start durable.
    repair(&session);
    let end = lock(&session.inner).state.view.shell_processes["sh1"]
        .end
        .clone();
    assert!(
        matches!(end, Some(ev_protocol::ShellEnd::TrackingLost { .. })),
        "{end:?}"
    );
    manager.shutdown().unwrap();
}

#[test]
fn repair_preserves_terminal_capacity_refusal_and_unwritten_ends() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let mut owner = lock(&session.inner);
    // Record starts only: this test launches no process or turn.
    let ends: Vec<_> = ["sh1", "sh2"]
        .into_iter()
        .map(|id| {
            session
                .append(
                    &mut owner,
                    ev_protocol::TYPE_SHELL_LIFECYCLE,
                    "shell_lifecycle",
                    json!({"id":id,"time":now(),"phase":"started",
                        "call_id":"fixture","command":"fixture","cwd":"/","pid":1}),
                    AppendClass::Normal,
                )
                .unwrap();
            ev_protocol::ShellLifecycle {
                id: id.into(),
                time: chrono::Utc::now().into(),
                phase: ev_protocol::ShellPhase::Exited {
                    duration_ms: 0,
                    exit_code: 0,
                },
            }
        })
        .collect();
    let size = owner.journal.size;
    owner.journal.size = crate::journal::MAX_LOG_BYTES + crate::journal::ENDING_HEADROOM;
    let refused = session
        .append(
            &mut owner,
            ev_protocol::TYPE_SHELL_LIFECYCLE,
            "shell_lifecycle",
            json!(ends[0]),
            AppendClass::ArchiveReplayableFinalization,
        )
        .unwrap_err();
    // The shell tracker retains terminal evidence when the journal refuses it.
    owner.broken = Some(refused.clone());
    owner.shell_ends.clone_from(&ends);
    for _ in 0..2 {
        assert_eq!(session.repair_storage(&mut owner).unwrap_err(), refused);
        assert_eq!(owner.broken.as_ref(), Some(&refused));
        assert!(!owner.journal.pending());
        assert_eq!(owner.shell_ends, ends);
        assert!(
            owner
                .state
                .view
                .shell_processes
                .values()
                .all(|p| p.end.is_none())
        );
    }

    // Undo the injected capacity refusal, then exercise an uncertain write.
    owner.journal.size = size;
    owner.journal.fail_next_sync();
    session.repair_storage(&mut owner).unwrap_err();
    assert!(owner.broken.is_some());
    assert!(owner.journal.pending());
    assert_eq!(owner.shell_ends.as_slice(), &ends[1..]);
    // The first end is now owned by the pending journal, not the queue.
    session.repair_storage(&mut owner).unwrap();
    assert!(owner.broken.is_none());
    assert_eq!(owner.shell_ends, []);
    assert!(!owner.journal.pending());
    assert!(
        owner
            .state
            .view
            .shell_processes
            .values()
            .all(|p| p.end.is_some())
    );
    let terminal_count = owner
        .journal
        .records(0)
        .filter(|event| text(&event["shell_lifecycle"], "phase") == "exited")
        .count();
    assert_eq!(terminal_count, 2);
    drop(owner);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
