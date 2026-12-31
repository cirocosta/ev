//! Records one step admits together share one write and one sync: they
//! are admitted in order, published once each after the sync, repaired as
//! a unit after a failed write, and torn by a crash only at a record end.
use super::*;
use std::io::Write as _;

fn start(turn: &str) -> (&'static str, &'static str, Value) {
    ("turn.start", "turn_start", json!({"id":turn}))
}
fn user(text: &str) -> (&'static str, &'static str, Value) {
    ("message", "message", json!({"role":"user","text":text}))
}
fn end(turn: &str) -> (&'static str, &'static str, Value) {
    let usage = serde_json::to_value(Usage::default()).unwrap();
    let ended = json!({"id":turn,"status":"done","error":"","reason":"","usage":usage});
    ("turn.end", "turn_end", ended)
}

/// The durable records `subscription` received so far, in order.
fn received(subscription: &Subscription) -> Vec<Published> {
    subscription
        .receiver
        .try_iter()
        .filter(|published| published["seq"].as_u64().unwrap_or(0) > 0)
        .collect()
}
fn seqs(published: &[Published]) -> Vec<u64> {
    published
        .iter()
        .map(|published| published["seq"].as_u64().unwrap())
        .collect()
}
fn bytes(published: &[Published]) -> Vec<u8> {
    published.iter().flat_map(|p| p.line.to_vec()).collect()
}
fn tool_call(id: &str, path: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: "read_file".into(),
        arguments: json!({"path": path}),
    }
}
/// A reply that asks for one read group of `paths`.
fn reads(turn: usize, paths: &[&str]) -> Message {
    Message {
        role: "assistant".into(),
        tool_calls: paths
            .iter()
            .enumerate()
            .map(|(n, path)| tool_call(&format!("call_{turn}_{n}"), path))
            .collect(),
        ..Message::default()
    }
}
fn answer() -> Message {
    Message {
        role: "assistant".into(),
        text: "done".into(),
        ..Message::default()
    }
}
fn contiguous(events: &[Value]) {
    for (n, event) in events.iter().enumerate() {
        assert_eq!(event["seq"], n as u64 + 1, "records stay contiguous");
    }
}

#[test]
fn a_group_publishes_each_record_once_in_order_after_one_sync() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let path = manager.path(text(&session.info(), "id"));
    let before = lock(&session.inner).state.last_seq;
    let subscription = session.subscribe(before).unwrap();
    let size = fs::metadata(&path).unwrap().len();
    {
        let mut owner = lock(&session.inner);
        let syncs = owner.journal.syncs;
        // the end is admitted against the state the start leaves.
        session
            .append_group(
                &mut owner,
                vec![start("one"), user("grouped"), end("one")],
                AppendClass::Normal,
            )
            .unwrap();
        assert_eq!(owner.journal.syncs, syncs + 1);
        assert!(owner.state.turn.is_none());
    }
    let published = received(&subscription);
    assert_eq!(seqs(&published), [before + 1, before + 2, before + 3]);
    let journal = fs::read(&path).unwrap();
    assert_eq!(journal[usize::try_from(size).unwrap()..], bytes(&published));
    // each record once: nothing more arrives.
    assert!(received(&subscription).is_empty());
    contiguous(&session.events());
    drop(subscription);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_refused_record_ends_the_group_after_writing_the_ones_before_it() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let path = manager.path(text(&session.info(), "id"));
    let before = lock(&session.inner).state.last_seq;
    let subscription = session.subscribe(before).unwrap();
    {
        let mut owner = lock(&session.inner);
        // a second start while the first turn runs is refused, as it would
        // be appended alone.
        let error = session
            .append_group(
                &mut owner,
                vec![start("two"), start("three"), user("never")],
                AppendClass::Normal,
            )
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Invalid);
        assert_eq!(owner.state.last_seq, before + 1);
        assert_eq!(owner.state.turn.as_deref(), Some("two"));
        assert!(owner.broken.is_none() && !owner.journal.pending());
        // a refused first record writes nothing.
        let size = fs::metadata(&path).unwrap().len();
        let error = session
            .append_group(
                &mut owner,
                vec![start("four"), end("two")],
                AppendClass::Normal,
            )
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Invalid);
        assert_eq!(fs::metadata(&path).unwrap().len(), size);
        session
            .append(
                &mut owner,
                "turn.end",
                "turn_end",
                end("two").2,
                AppendClass::Normal,
            )
            .unwrap();
    }
    let published = received(&subscription);
    assert_eq!(seqs(&published), [before + 1, before + 2]);
    assert_eq!(text(&published[0], "type"), "turn.start");
    assert!(fs::read(&path).unwrap().ends_with(&bytes(&published)));
    contiguous(&session.events());
    drop(subscription);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn retry_cannot_clear_a_failed_durable_refold() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let (repaired, still_fenced) = {
        let mut owner = lock(&session.inner);
        // inject a broken durable prefix in this fixture, with no pending write.
        let seq = owner.state.last_seq + 2;
        owner
            .journal
            .append(
                &json!({"seq":seq,"time":"2026-01-01T00:00:00Z","type":"status","status":{}}),
                AppendClass::Normal,
            )
            .unwrap();
        let cause = SessionError::invalid("the group could not be restored");
        Session::restore_durable(&mut owner, &cause);
        assert!(owner.broken.is_some() && !owner.journal.pending());
        let repaired = session.repair_storage(&mut owner);
        (repaired, owner.broken.is_some())
    };
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
    assert_eq!(
        repaired.unwrap_err().message,
        "the group could not be restored"
    );
    assert!(still_fenced);
}

#[test]
fn a_failed_group_sync_holds_the_group_until_repair_writes_it_as_a_unit() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let id = text(&session.info(), "id").to_owned();
    let path = manager.path(&id);
    let before = lock(&session.inner).state.last_seq;
    let subscription = session.subscribe(before).unwrap();
    let follower = session.subscribe_passive(before).unwrap();
    let durable = fs::read(&path).unwrap();
    {
        let mut owner = lock(&session.inner);
        let messages = owner.state.message_records.len();
        owner.journal.fail_next_sync();
        assert!(
            session
                .append_group(
                    &mut owner,
                    vec![start("five"), user("uncertain")],
                    AppendClass::Normal,
                )
                .is_err()
        );
        // the uncertain write of today: fenced, the state of the durable
        // records, nothing published.
        assert!(owner.broken.is_some());
        assert!(owner.journal.pending());
        assert_eq!(owner.state.last_seq, before);
        assert!(owner.state.turn.is_none());
        assert_eq!(owner.state.message_records.len(), messages);
        assert!(!session.idle(&owner, Duration::ZERO));
        let error = session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                start("six").2,
                AppendClass::Normal,
            )
            .unwrap_err();
        assert_eq!(error.code, owner.broken.as_ref().unwrap().code);
        assert!(received(&subscription).is_empty());
        // the group's bytes may have reached the file; repair replaces them.
        assert!(fs::read(&path).unwrap().starts_with(&durable));
        session.repair_storage(&mut owner).unwrap();
        assert!(owner.broken.is_none() && !owner.journal.pending());
    }
    assert!(follower.receiver.is_disconnected());
    assert_ne!(
        follower.live["live"]["lineage"],
        session.subscribe_passive(before).unwrap().live["live"]["lineage"]
    );
    // the repair publishes the group, then the turn it opened runs.
    let mut repaired = received(&subscription);
    assert_eq!(seqs(&repaired), [before + 1, before + 2]);
    assert_eq!(
        repaired.iter().map(|p| text(p, "type")).collect::<Vec<_>>(),
        ["turn.start", "message"]
    );
    done(&session);
    repaired.extend(received(&subscription));
    let last = lock(&session.inner).state.last_seq;
    assert_eq!(seqs(&repaired), (before + 1..=last).collect::<Vec<_>>());
    assert_eq!(repaired.last().unwrap()["turn_end"]["status"], "done");
    assert_eq!(
        fs::read(&path).unwrap(),
        [durable, bytes(&repaired)].concat()
    );
    contiguous(&session.events());

    // settled again, it unloads, and a viewer reads every record once.
    drop(subscription);
    drop(session);
    wait(|| manager.unload_idle(Duration::ZERO).len() == 1);
    let Attached::Dormant(dormant) = manager.attach(&id, 0).unwrap() else {
        panic!("the unloaded session attached live");
    };
    assert_eq!(dormant.replay.concat(), fs::read(&path).unwrap());
    assert_eq!(dormant.next, last);
    drop(dormant);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// A session whose turn opening for input `first` failed to sync.
fn failed_opening(script: &Script) -> (PathBuf, Manager, Arc<Session>, Input) {
    let (root, manager, session) = fixture(script);
    let first = input("first");
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "input",
                "input",
                json!(first),
                AppendClass::Normal,
            )
            .unwrap();
        owner.journal.fail_next_sync();
    }
    session.start_turn();
    {
        let owner = lock(&session.inner);
        assert!(owner.broken.is_some());
        assert!(owner.state.turn.is_none() && owner.cancel.is_none());
        assert_eq!(owner.state.queue().len(), 1);
    }
    assert!(lock(&script.requests).is_empty());
    (root, manager, session, first)
}

/// The user texts of each provider request's last message.
fn asked(script: &Script) -> Vec<String> {
    lock(&script.requests)
        .iter()
        .map(|request| request.messages.last().unwrap().text.clone())
        .collect()
}

#[test]
fn exact_label_retry_repairs_only_its_receipt() {
    use ev_protocol::session_labels::{EVENT, Label, SetLabels};

    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let queued = input("keep queued during metadata repair");
    let edit = SetLabels {
        request_id: new_id(),
        expected_incarnation: text(&session.info(), "incarnation").to_owned(),
        expected_revision: 0,
        labels: vec![Label {
            key: "stage".into(),
            value: "review".into(),
        }],
    };
    let seq = {
        let mut owner = lock(&session.inner);
        session
            .append_group(
                &mut owner,
                vec![start("stranded"), ("input", "input", json!(queued))],
                AppendClass::Normal,
            )
            .unwrap();
        owner.journal.fail_next_sync();
        owner.state.last_seq
    };
    let id = session.id();
    let failure = manager.set_labels(&id, edit.clone()).unwrap_err();
    assert_eq!(session.last_seq(), seq);
    assert_eq!(
        lock(&session.inner).journal.pending_first().unwrap()["type"],
        EVENT
    );

    let mut different = edit.clone();
    different.labels[0].value = "different".into();
    let rejected = manager.set_labels(&id, different).unwrap_err();
    assert_eq!(rejected.code, failure.code);
    assert_eq!(rejected.message, failure.message);
    assert_eq!(session.last_seq(), seq);
    assert!(lock(&session.inner).journal.pending());

    let receipt = manager.set_labels(&id, edit.clone()).unwrap();
    assert_eq!(receipt.request_id, edit.request_id);
    assert_eq!(receipt.revision, 1);
    assert_eq!(receipt.current_revision, 1);
    assert_eq!(receipt.labels, edit.labels);
    assert_eq!(manager.set_labels(&id, edit).unwrap(), receipt);
    {
        let owner = lock(&session.inner);
        assert!(!owner.journal.pending());
        assert!(owner.broken.is_none());
        assert_eq!(owner.state.last_seq, seq + 1);
        assert_eq!(owner.state.turn.as_deref(), Some("stranded"));
        assert_eq!(owner.state.queue().len(), 1);
        assert_eq!(owner.state.queue()[0].id, queued.id);
    }
    assert_eq!(kinds(&session.events(), EVENT), 1);
    assert_eq!(asked(&script), Vec::<String>::new());
    // The metadata receipt must not erase the background's obligation.
    manager.settle_stopped_work();
    assert_eq!(kinds(&session.events(), "turn.end"), 1);
    assert_eq!(kinds(&session.events(), "discard"), 1);
    assert_eq!(asked(&script), Vec::<String>::new());
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn archive_rechecks_the_turn_after_replaying_worker_finalization() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let queued = input("keep queued until archive is admitted");
    let seq = {
        let mut owner = lock(&session.inner);
        session
            .append_group(
                &mut owner,
                vec![start("stranded"), ("input", "input", json!(queued))],
                AppendClass::Normal,
            )
            .unwrap();
        owner.journal.fail_next_sync();
        session
            .end_turn(&mut owner, Usage::default(), None, false)
            .unwrap_err();
        assert!(owner.broken.is_some());
        assert_eq!(owner.journal.pending_first().unwrap()["type"], "turn.end");
        owner.state.last_seq
    };
    let archive = |turn: &str| ev_protocol::ArchiveRequest {
        expected_turn: Some(turn.into()),
        ..Default::default()
    };
    for (turn, advanced) in [("wrong", 0), ("stranded", 1)] {
        let error = manager
            .archive_loaded(&session, "client", archive(turn), |_| {
                panic!("a stale retry must not drain terminals")
            })
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::ArchiveTurnMismatch);
        let owner = lock(&session.inner);
        assert_eq!(owner.state.last_seq, seq + advanced);
        assert_eq!(owner.journal.pending(), advanced == 0);
        assert!(!owner.ending());
        assert_eq!(owner.state.queue()[0].id, queued.id);
    }
    assert_eq!(asked(&script), Vec::<String>::new());
    manager
        .archive_with(&session.id(), "client", archive(""))
        .unwrap();
    assert!(session.is_closed());
    assert_eq!(kinds(&session.events(), "turn.end"), 1);
    assert_eq!(kinds(&session.events(), "close"), 1);
    assert_eq!(asked(&script), Vec::<String>::new());
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn archive_retries_failed_close_discard() {
    retry_close_finalization("", "discard", ("input", "input", json!(input("never run"))));
}

#[test]
fn archive_retries_failed_unread_steer_withdrawal() {
    let unread = Input {
        mode: "steer".into(),
        turn: Some("stranded".into()),
        ..input("never delivered")
    };
    retry_close_finalization("stranded", "discard", ("input", "input", json!(unread)));
}

#[test]
fn archive_retries_failed_turn_answer() {
    retry_close_finalization(
        "stranded",
        "answer",
        (
            "question",
            "question",
            json!({"id":"q","call_id":"ask","questions":[{"question":"Which scope?"}]}),
        ),
    );
}

fn retry_close_finalization(turn: &str, kind: &str, seed: (&'static str, &'static str, Value)) {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let seq = {
        let mut owner = lock(&session.inner);
        let mut records = Vec::new();
        if !turn.is_empty() {
            records.push(start(turn));
        }
        records.push(seed);
        session
            .append_group(&mut owner, records, AppendClass::Normal)
            .unwrap();
        owner.journal.fail_next_sync();
        owner.state.last_seq
    };
    let archive = || ev_protocol::ArchiveRequest {
        expected_turn: Some(turn.into()),
        ..Default::default()
    };
    let fail = || {
        manager
            .archive_loaded(&session, "client", archive(), |_| {
                panic!("failed archive must not drain terminals")
            })
            .unwrap_err()
    };
    let failure = fail();
    assert!(failure.message.contains("injected sync failure"));
    {
        let mut owner = lock(&session.inner);
        assert!(owner.closing);
        assert_eq!(owner.state.last_seq, seq);
        assert_eq!(owner.journal.pending_first().unwrap()["type"], kind);
        owner.journal.fail_next_sync();
    }
    assert_eq!(fail(), failure);
    assert_eq!(session.last_seq(), seq);
    manager
        .archive_with(&session.id(), "client", archive())
        .unwrap_or_else(|err| panic!("{kind}: {err}"));
    let events = session.events();
    contiguous(&events);
    assert_eq!(kinds(&events, kind), 1);
    assert_eq!(kinds(&events, "close"), 1);
    assert!(lock(&session.inner).state.archive_complete());
    assert_eq!(asked(&script), Vec::<String>::new());
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn archive_cascade_resumes_closing_after_replaying_turn_end() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let incarnation = text(&session.info(), "incarnation").to_owned();
    let seq = {
        let mut owner = lock(&session.inner);
        session
            .append_group(&mut owner, vec![start("stranded")], AppendClass::Normal)
            .unwrap();
        owner.journal.fail_next_sync();
        owner.state.last_seq
    };
    let archive = |turn: &str| ev_protocol::ArchiveRequest {
        expected_incarnation: Some(incarnation.clone()),
        expected_turn: Some(turn.into()),
        stop_children: Some(ev_protocol::StopChildren {
            incarnation: incarnation.clone(),
            children: vec![],
        }),
        ..Default::default()
    };
    let fail = || {
        manager
            .archive_loaded(&session, "client", archive("stranded"), |_| {
                panic!("failed archive must not drain terminals")
            })
            .unwrap_err()
    };
    assert!(fail().message.contains("injected sync failure"));
    {
        let owner = lock(&session.inner);
        assert!(owner.closing && !owner.cascading);
        assert_eq!(owner.journal.pending_first().unwrap()["type"], "turn.end");
    }
    assert_eq!(fail().code, ErrorCode::ArchiveTurnMismatch);
    assert_eq!(session.last_seq(), seq + 1);
    manager
        .archive_loaded(&session, "client", archive(""), |session| {
            assert!(
                !lock(&session.inner).cascading,
                "already settled; no new cascade"
            );
        })
        .unwrap();
    let events = session.events();
    contiguous(&events);
    assert_eq!(kinds(&events, "turn.end"), 1);
    assert_eq!(kinds(&events, "close"), 1);
    assert!(lock(&session.inner).state.archive_complete());
    assert_eq!(asked(&script), Vec::<String>::new());
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn archive_finalizes_a_workerless_turn_after_replaying_prior_activity() {
    let script = Script::new(vec![]);
    script.release.store(false, Ordering::Release);
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("interrupted")).unwrap();
    wait(|| !asked(&script).is_empty());
    let turn = lock(&session.inner).state.turn.clone().unwrap();
    lock(&session.inner).journal.fail_next_sync();
    session.set_meta("client", title(1)).unwrap_err();
    wait(|| lock(&session.inner).cancel.is_none());
    assert_eq!(
        lock(&session.inner).state.turn.as_deref(),
        Some(turn.as_str())
    );

    manager
        .archive_with(
            &session.id(),
            "client",
            ev_protocol::ArchiveRequest {
                expected_turn: Some(turn),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(asked(&script), ["interrupted"]);
    assert_eq!(kinds(&session.events(), "turn.end"), 1);
    assert_eq!(kinds(&session.events(), "close"), 1);
    assert!(session.is_closed());
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_interrupt_ends_a_turn_that_a_failed_write_stopped() {
    let script = Script::new(vec![]);
    script.release.store(false, Ordering::Release);
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("interrupted")).unwrap();
    wait(|| !asked(&script).is_empty());
    let turn = lock(&session.inner).state.turn.clone().unwrap();
    lock(&session.inner).journal.fail_next_sync();
    session.set_meta("client", title(1)).unwrap_err();
    wait(|| lock(&session.inner).cancel.is_none());
    // the turn still shows as running, with why it does not go on.
    let info = session.info();
    assert_eq!(info["status"], "running");
    let activity = text(&info, "activity");
    assert!(activity.contains("injected sync failure"), "{activity}");
    assert!(
        activity.contains("journal repair is required"),
        "{activity}"
    );

    // the disk can still be full.
    lock(&session.inner).journal.fail_next_sync();
    session.interrupt("client", &turn).unwrap_err();
    session.interrupt("client", &turn).unwrap();
    let info = session.info();
    assert_eq!(
        (&info["status"], &info["activity"]),
        (&json!("idle"), &json!(""))
    );
    let events = session.events();
    let ended = events.iter().find(|e| text(e, "type") == "turn.end");
    let ended = &ended.unwrap()["turn_end"];
    assert_eq!(ended["status"], "interrupted");
    assert!(text(ended, "error").contains("injected sync failure"));
    assert_eq!(asked(&script), ["interrupted"]);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_background_leaves_refused_input_to_its_sender() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let refused = input("refused");
    lock(&session.inner).journal.fail_next_sync();
    session.submit("client", refused.clone()).unwrap_err();
    manager.settle_stopped_work();
    assert!(lock(&session.inner).broken.is_some());
    assert_eq!(asked(&script), Vec::<String>::new());
    session.submit("client", refused).unwrap();
    wait(|| session.info()["status"] == "idle" && asked(&script) == ["refused"]);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_background_ends_an_unwritten_opening_without_running_it() {
    for full in [false, true] {
        let script = Script::new(vec![]);
        let (root, manager, session, _) = failed_opening(&script);
        if full {
            // the disk is still full, and a message arrives before the next pass.
            lock(&session.inner).journal.fail_next_sync();
            manager.settle_stopped_work();
            assert!(lock(&session.inner).broken.is_some());
            let second = Input {
                mode: "queue".into(),
                ..input("second")
            };
            session.submit("client", second).unwrap();
            wait(|| asked(&script).len() == 2);
            done(&session);
            assert_eq!(asked(&script), ["first", "second"]);
        } else {
            manager.settle_stopped_work();
            assert_eq!(session.info()["status"], "idle");
            let events = session.events();
            let ended = events.iter().find(|e| text(e, "type") == "turn.end");
            assert_eq!(ended.unwrap()["turn_end"]["status"], "error");
            assert_eq!(asked(&script), Vec::<String>::new());
        }
        assert!(lock(&session.inner).broken.is_none());
        contiguous(&session.events());
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn a_fresh_message_cannot_restart_the_queue_of_a_stopped_turn() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let queued = |text| Input {
        mode: "queue".into(),
        ..input(text)
    };
    {
        let mut owner = lock(&session.inner);
        session
            .append_group(
                &mut owner,
                vec![
                    start("stopped"),
                    ("input", "input", json!(queued("one"))),
                    ("input", "input", json!(queued("two"))),
                ],
                AppendClass::Normal,
            )
            .unwrap();
        owner.journal.fail_next_sync();
    }
    session.set_meta("client", title(1)).unwrap_err();
    lock(&session.inner).journal.fail_sync_for("discard");
    manager.settle_stopped_work();
    assert!(lock(&session.inner).broken.is_some());
    session.submit("client", queued("fresh")).unwrap();
    wait(|| session.info()["status"] == "idle");
    assert_eq!(asked(&script), ["fresh"]);
    assert_eq!(kinds(&session.events(), "discard"), 2);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_background_goes_on_after_the_disk_fills_up_again() {
    // each pass gets one write further.
    for kinds_failing in [
        &["answer"][..],
        &["turn.end"],
        &["discard"],
        &["answer", "turn.end", "discard"],
    ] {
        let script = Script::new(vec![]);
        let (root, manager, session) = fixture(&script);
        {
            let mut owner = lock(&session.inner);
            let question = json!({"id":"q","call_id":"ask","questions":[{"question":"Which?"}]});
            let queued = ["one", "two"].map(|text| {
                let queued = Input {
                    mode: "queue".into(),
                    ..input(text)
                };
                ("input", "input", json!(queued))
            });
            let mut records = vec![start("stopped"), ("question", "question", question)];
            records.extend(queued);
            session
                .append_group(&mut owner, records, AppendClass::Normal)
                .unwrap();
            owner.recovery_usage.input_tokens = 37;
            owner.journal.fail_next_sync();
        }
        session.set_meta("client", title(1)).unwrap_err();
        for kind in kinds_failing {
            lock(&session.inner).journal.fail_sync_for(kind);
            manager.settle_stopped_work();
            assert!(lock(&session.inner).broken.is_some(), "{kind}");
        }
        manager.settle_stopped_work();
        assert!(lock(&session.inner).broken.is_none());
        let info = session.info();
        assert_eq!(
            (&info["status"], &info["question"]),
            (&json!("idle"), &Value::Null)
        );
        let events = session.events();
        contiguous(&events);
        let count = |kind: &str| kinds(&events, kind);
        assert_eq!(
            (count("turn.end"), count("answer"), count("discard")),
            (1, 1, 2)
        );
        let end = events
            .iter()
            .find_map(|event| event.get("turn_end"))
            .unwrap();
        assert_eq!(end["usage"]["input_tokens"], 37, "{kinds_failing:?}");
        assert_eq!(lock(&session.inner).recovery_usage.input_tokens, 0);
        assert_eq!(asked(&script), Vec::<String>::new());
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn archive_does_not_repair_or_run_an_uncertain_turn_opening() {
    let script = Script::new(vec![]);
    let (root, manager, session, _) = failed_opening(&script);
    let seq = session.last_seq();
    let request = ev_protocol::ArchiveRequest {
        expected_turn: Some(String::new()),
        ..Default::default()
    };
    manager
        .archive_with(&session.id(), "client", request)
        .unwrap_err();
    {
        let owner = lock(&session.inner);
        assert_eq!(owner.state.last_seq, seq);
        assert_eq!(owner.journal.pending_first().unwrap()["type"], "turn.start");
        assert!(!owner.ending());
        assert!(owner.cancel.is_none());
    }
    assert_eq!(asked(&script), Vec::<String>::new());
    // an operation that normally repairs storage can still run the opening.
    session
        .submit(
            "client",
            Input {
                mode: "queue".into(),
                ..input("second")
            },
        )
        .unwrap();
    // the session is idle for a moment between the two turns
    wait(|| asked(&script).len() == 2);
    done(&session);
    assert_eq!(asked(&script), ["first", "second"]);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_repaired_turn_opening_runs_its_turn_whatever_repairs_it() {
    for repair in ["submit", "storage"] {
        let script = Script::new(vec![]);
        let (root, manager, session, first) = failed_opening(&script);
        // the opening becomes durable as one unit and its turn runs.
        let turns = if repair == "submit" {
            // queued, so it waits for the repaired turn to end.
            let second = Input {
                mode: "queue".into(),
                ..input("second")
            };
            session.submit("client", second).unwrap();
            2
        } else {
            session.repair_storage(&mut lock(&session.inner)).unwrap();
            1
        };
        wait(|| {
            kinds(&session.events(), "turn.end") == turns && session.info()["status"] == "idle"
        });
        let events = session.events();
        contiguous(&events);
        assert_eq!(kinds(&events, "turn.start"), turns, "{repair}");
        assert!(
            events
                .iter()
                .filter_map(|e| e.get("turn_end"))
                .all(|ended| ended["status"] == "done"),
            "{repair}"
        );
        let delivered = |id: &str| {
            events
                .iter()
                .filter(|e| e["message"]["input"] == id)
                .count()
        };
        assert_eq!(delivered(&first.id), 1, "{repair}");
        assert!(
            !events.iter().any(|e| e.get("discard").is_some()),
            "{repair}"
        );
        // each input is answered in its own turn, once.
        let expected: Vec<_> = ["first", "second"][..turns]
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(asked(&script), expected, "{repair}");
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn a_repaired_refused_opening_does_not_run_its_turn() {
    for delivery_admitted in [false, true] {
        let script = Script::new(vec![]);
        let (root, manager, session) = fixture(&script);
        let first = input(
            if delivery_admitted {
                "short".into()
            } else {
                "long".repeat(1024)
            }
            .as_str(),
        );
        let id = session.id();
        let child = ev_protocol::child_id(&id, "call_d");
        {
            let mut owner = lock(&session.inner);
            session
                .append(
                    &mut owner,
                    "input",
                    "input",
                    json!(first),
                    AppendClass::Normal,
                )
                .unwrap();
            session
                .append(&mut owner, "delegation", "delegation", json!({"action":"start","child":child,"call":"call_d","task":"look","status":"starting"}), AppendClass::Normal)
                .unwrap();
            session
                .append(&mut owner, "delegation", "delegation", json!({"action":"update","child":child,"status":"done","text":"answer".repeat(1024)}), AppendClass::Normal)
                .unwrap();
            // start and a short delivery fit, but not a long delivery or result.
            owner.journal.limit = Some(owner.journal.size + 1024);
            owner.journal.fail_next_sync();
        }
        session.start_turn();
        {
            let mut owner = lock(&session.inner);
            assert!(owner.journal.pending());
            assert!(owner.state.turn.is_none());
            assert_eq!(owner.state.queue(), std::slice::from_ref(&first));
            owner.journal.limit = None;
        }
        assert!(script.requests().is_empty());
        session.repair_storage(&mut lock(&session.inner)).unwrap();
        crate::tests::done(&session);
        session.submit("client", first.clone()).unwrap();
        assert_eq!(
            script.requests().len(),
            0,
            "delivery admitted: {delivery_admitted}"
        );
        let events = session.events();
        let ended = events
            .iter()
            .find_map(|event| event.get("turn_end"))
            .unwrap();
        assert_eq!(
            ended["error"],
            "the session log reached its size limit; start a new session"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event["message"]["input"] == first.id)
                .count(),
            usize::from(delivery_admitted)
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event["input"]["id"] == first.id)
                .count(),
            1
        );
        assert!(
            !events
                .iter()
                .any(|event| event["message"]["delegation"] == child)
        );
        let expected_queue = if delivery_admitted {
            &[][..]
        } else {
            std::slice::from_ref(&first)
        };
        assert_eq!(lock(&session.inner).state.queue(), expected_queue);
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn closing_after_a_failed_opening_ends_its_turn_without_running_it() {
    let script = Script::new(vec![]);
    let (root, manager, session, first) = failed_opening(&script);
    session.close("client").unwrap();
    let events = session.events();
    contiguous(&events);
    let ended: Vec<_> = events.iter().filter_map(|e| e.get("turn_end")).collect();
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0]["status"], "error");
    assert_eq!(
        events
            .iter()
            .filter(|e| e["message"]["input"] == first.id)
            .count(),
        1
    );
    assert!(lock(&script.requests).is_empty());
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_write_torn_inside_a_group_is_replaced_by_the_group_on_repair() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let path = manager.path(text(&session.info(), "id"));
    let before = lock(&session.inner).state.last_seq;
    let subscription = session.subscribe(before).unwrap();
    let durable = fs::read(&path).unwrap();
    {
        let mut owner = lock(&session.inner);
        // the write stops inside the group's second record.
        let first = journal::encode(
            &json!({"seq":before+1,"time":now(),"type":"turn.start","turn_start":{"id":"torn"}}),
        )
        .unwrap();
        owner.journal.fail_next_write_after(first.len() + 10);
        assert!(
            session
                .append_group(
                    &mut owner,
                    vec![start("torn"), user("cut"), end("torn")],
                    AppendClass::Normal
                )
                .is_err()
        );
        assert!(owner.broken.is_some() && owner.journal.pending());
        assert_eq!(
            fs::read(&path).unwrap().len(),
            durable.len() + first.len() + 10
        );
        assert!(received(&subscription).is_empty());
        session.repair_storage(&mut owner).unwrap();
    }
    let repaired = received(&subscription);
    assert_eq!(seqs(&repaired), [before + 1, before + 2, before + 3]);
    assert_eq!(repaired[2]["turn_end"]["status"], "done");
    assert_eq!(
        fs::read(&path).unwrap(),
        [durable, bytes(&repaired)].concat()
    );
    assert!(received(&subscription).is_empty());
    contiguous(&session.events());
    drop(subscription);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn after_a_failed_group_the_state_is_what_a_load_of_the_journal_builds() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let path = manager.path(text(&session.info(), "id"));
    session.submit("client", input("hello")).unwrap();
    done(&session);
    let summary = session.info();
    let mut owner = lock(&session.inner);
    let durable = fs::read(&path).unwrap();
    owner.journal.fail_next_sync();
    assert!(
        session
            .append_group(
                &mut owner,
                vec![start("lost"), user("lost"), end("lost")],
                AppendClass::Normal
            )
            .is_err()
    );
    // the group's bytes reached the file; a load of the durable ones is the
    // state the session holds.
    let copy = root.join("durable.jsonl");
    fs::write(&copy, &durable).unwrap();
    let (_, loaded) = open_journal(&copy, || {}).unwrap();
    assert!(owner.state == loaded, "the state differs from a load");
    assert_eq!(owner.state.last_seq, loaded.last_seq);
    assert_eq!(
        owner.state.message_records.len(),
        loaded.message_records.len()
    );
    drop(owner);
    let mut after = session.info();
    after["status"] = summary["status"].clone();
    assert_eq!(after, summary);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_changed_callback_runs_once_per_record_after_the_group_is_published() {
    let root = std::env::temp_dir().join(format!("ev-session-test-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(Script::new(vec![])));
    let receiver = Arc::new(Mutex::new(None::<flume::Receiver<Published>>));
    let calls = Arc::new(Mutex::new(Vec::new()));
    config.changed = Some(Arc::new({
        let (receiver, calls) = (receiver.clone(), calls.clone());
        move |_: &str, kind: &str| {
            let queued = lock(&receiver).as_ref().map_or(0, flume::Receiver::len);
            lock(&calls).push((kind.to_owned(), queued));
        }
    }));
    let manager = Manager::open(config).unwrap();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            Settings {
                provider: "test".into(),
                model: "test-model".into(),
                ..Settings::default()
            },
            None,
        )
        .unwrap();
    let before = lock(&session.inner).state.last_seq;
    let subscription = session.subscribe(before).unwrap();
    *lock(&receiver) = Some(subscription.receiver.clone());
    for (turn, fail_sync) in [("cb", false), ("replay", true)] {
        lock(&calls).clear();
        {
            let mut owner = lock(&session.inner);
            if fail_sync {
                owner.journal.fail_next_sync();
            }
            let append = session.append_group(
                &mut owner,
                vec![start(turn), user(turn), end(turn)],
                AppendClass::Normal,
            );
            if fail_sync {
                append.unwrap_err();
                assert_eq!(lock(&calls).len(), 0);
                session.replay_journal_only(&mut owner).unwrap();
            } else {
                append.unwrap();
            }
        }
        let batch = lock(&calls).clone();
        let kinds: Vec<_> = batch.iter().map(|(kind, _)| kind.as_str()).collect();
        assert_eq!(kinds, ["turn.start", "message", "turn.end"]);
        // every record was published before the first callback.
        assert!(batch.iter().all(|(_, queued)| *queued >= 3), "{batch:?}");
        for _ in subscription.receiver.try_iter() {}
    }
    drop(subscription);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_refused_input_near_the_size_limit_ends_the_turn_and_stays_queued() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let mut big = input("big");
    big.text = "x".repeat(4096);
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "input",
                "input",
                json!(big),
                AppendClass::Normal,
            )
            .unwrap();
        // room for the turn's start, not for its input.
        owner.journal.size = journal::MAX_LOG_BYTES - 1024;
    }
    session.start_turn();
    thread::sleep(Duration::from_millis(50));
    let events = session.events();
    contiguous(&events);
    assert_eq!(kinds(&events, "turn.start"), 1);
    let ended: Vec<_> = events.iter().filter_map(|e| e.get("turn_end")).collect();
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0]["status"], "error");
    {
        let owner = lock(&session.inner);
        assert_eq!(owner.state.queue().len(), 1);
        assert!(owner.broken.is_none() && owner.cancel.is_none());
    }
    // nothing starts the turn again on its own.
    thread::sleep(Duration::from_millis(100));
    assert_eq!(kinds(&session.events(), "turn.start"), 1);
    assert!(lock(&script.requests).is_empty());
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// The journal of `id` cut to `bytes`, loaded by a new manager over a new
/// directory, as after a crash.
fn reload(id: &str, bytes: &[u8], script: &Script) -> (PathBuf, Manager, Arc<Session>) {
    let root = std::env::temp_dir().join(format!("ev-session-test-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(script.clone()));
    let manager = Manager::open(config).unwrap();
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(manager.path(id))
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }
    let session = manager.get(id).unwrap();
    (root, manager, session)
}

/// Each journal line's end offset.
fn line_ends(bytes: &[u8]) -> Vec<usize> {
    memchr::memchr_iter(b'\n', bytes).map(|n| n + 1).collect()
}

#[test]
fn a_crash_inside_a_turn_opening_recovers_each_prefix() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    let voice =
        |action: &str, text: &str| json!({"action":action,"role":"user","text":text,"by":"v"});
    {
        let mut owner = lock(&session.inner);
        for value in [
            voice("start", ""),
            voice("utterance", "said aloud"),
            voice("end", ""),
        ] {
            session
                .append(&mut owner, "voice", "voice", value, AppendClass::Normal)
                .unwrap();
        }
        let child = ev_protocol::child_id(&id, "call_d");
        session
            .append(&mut owner, "delegation", "delegation", json!({"action":"start","child":child,"call":"call_d","task":"look","status":"starting"}), AppendClass::Normal)
            .unwrap();
        session
            .append(&mut owner, "delegation", "delegation", json!({"action":"update","child":child,"status":"done","text":"the child's answer"}), AppendClass::Normal)
            .unwrap();
    }
    session.submit("client", input("first")).unwrap();
    done(&session);
    let journal = fs::read(manager.path(&id)).unwrap();
    let events = session.events();
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
    // the opening: start, voice context, input, delegation result.
    let opening = events
        .iter()
        .position(|e| text(e, "type") == "turn.start")
        .unwrap();
    assert_eq!(events[opening + 1]["message"]["voice"], true);
    assert!(events[opening + 2]["message"]["input"].is_string());
    assert!(events[opening + 3]["message"]["delegation"].is_string());
    let ends = line_ends(&journal);
    for kept in 1..=3 {
        let cut = ends[opening + kept - 1];
        // the next record of the group is torn.
        let torn = &journal[..cut + 7];
        let reloaded = Script::new(vec![]);
        let (root, manager, session) = reload(&id, torn, &reloaded);
        let events = session.events();
        contiguous(&events);
        let ended: Vec<_> = events.iter().filter_map(|e| e.get("turn_end")).collect();
        assert_eq!(ended.len(), 1, "kept {kept}");
        assert_eq!(ended[0]["status"], "interrupted", "kept {kept}");
        let voiced = events
            .iter()
            .filter(|e| e["message"]["voice"] == true)
            .count();
        assert_eq!(voiced, usize::from(kept >= 2), "kept {kept}");
        let delivered = events.iter().any(|e| e["message"]["text"] == "first");
        let discarded = events.iter().any(|e| e.get("discard").is_some());
        assert_eq!((delivered, discarded), (kept >= 3, kept < 3), "kept {kept}");
        // the delegation result never reached the turn: it waits, paused,
        // and the next input delivers it once.
        assert!(
            lock(&session.inner).state.view.delegations()[0].paused,
            "kept {kept}"
        );
        session.submit("client", input("second")).unwrap();
        wait(|| kinds(&session.events(), "turn.end") == 2 && session.info()["status"] == "idle");
        let events = session.events();
        contiguous(&events);
        let results = events
            .iter()
            .filter(|e| e["message"]["delegation"].is_string())
            .count();
        assert_eq!(results, 1, "kept {kept}");
        assert_eq!(asked(&reloaded).len(), 1, "kept {kept}");
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn a_read_group_torn_after_some_results_pairs_every_call_once() {
    let paths = ["a.txt", "b.txt", "c.txt"];
    let script = Script::new(vec![reads(0, &paths), answer()]);
    let (root, manager, session) = fixture(&script);
    for name in paths {
        fs::write(root.join(name), format!("{name}\n")).unwrap();
    }
    let id = text(&session.info(), "id").to_owned();
    session.submit("client", input("read three files")).unwrap();
    done(&session);
    let journal = fs::read(manager.path(&id)).unwrap();
    let events = session.events();
    manager.shutdown().unwrap();
    let first = events
        .iter()
        .position(|e| e["message"]["role"] == "tool")
        .unwrap();
    let ends = line_ends(&journal);
    for kept in 1..=2 {
        let torn = &journal[..ends[first + kept - 1] + 5];
        let reloaded = Script::new(vec![]);
        let (other, manager, session) = reload(&id, torn, &reloaded);
        for name in paths {
            fs::write(other.join(name), format!("{name}\n")).unwrap();
        }
        session.submit("client", input("go on")).unwrap();
        wait(|| kinds(&session.events(), "turn.end") == 2 && session.info()["status"] == "idle");
        contiguous(&session.events());
        let requests = lock(&reloaded.requests).clone();
        assert_eq!(requests.len(), 1, "kept {kept}");
        let messages = &requests[0].messages;
        let calls: Vec<_> = messages
            .iter()
            .flat_map(|m| m.tool_calls.iter().map(|c| c.id.clone()))
            .collect();
        assert_eq!(calls.len(), 3, "kept {kept}");
        for call in calls {
            let answered = messages
                .iter()
                .filter(|m| m.role == "tool" && m.tool_call_id == call)
                .count();
            assert_eq!(answered, 1, "kept {kept}: {call}");
        }
        manager.shutdown().unwrap();
        fs::remove_dir_all(other).unwrap();
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_read_group_records_its_results_with_one_sync() {
    let script = Script::new(vec![reads(0, &["a.txt", "b.txt", "c.txt"]), answer()]);
    let (root, manager, session) = fixture(&script);
    for name in ["a.txt", "b.txt", "c.txt"] {
        fs::write(root.join(name), format!("{name}\n")).unwrap();
    }
    let before = lock(&session.inner).state.last_seq;
    let subscription = session.subscribe(before).unwrap();
    let syncs = lock(&session.inner).journal.syncs;
    session.submit("client", input("read three files")).unwrap();
    done(&session);
    let events = session.events();
    contiguous(&events);
    let results: Vec<_> = events
        .iter()
        .filter(|e| e["message"]["role"] == "tool")
        .collect();
    assert_eq!(results.len(), 3);
    assert!(results.iter().all(|e| e["message"]["failed"] == false));
    let first = results[0]["seq"].as_u64().unwrap();
    assert_eq!(
        results
            .iter()
            .map(|e| e["seq"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [first, first + 1, first + 2]
    );
    // the input alone; then the turn start and its input as one write; the
    // prompt; the call; the three results as one write; the answer; the end.
    let appended = events.len() as u64 - before;
    assert_eq!(appended, 10);
    assert_eq!(lock(&session.inner).journal.syncs - syncs, 7);
    let published = received(&subscription);
    assert_eq!(
        seqs(&published),
        (before + 1..=before + appended).collect::<Vec<_>>()
    );
    let path = manager.path(text(&session.info(), "id"));
    assert!(fs::read(&path).unwrap().ends_with(&bytes(&published)));
    drop(subscription);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_group_torn_by_a_crash_keeps_its_whole_records_for_viewers_and_loads() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let id = text(&session.info(), "id").to_owned();
    let path = manager.path(&id);
    session.submit("client", input("hello")).unwrap();
    done(&session);
    drop(session);
    wait(|| manager.unload_idle(Duration::ZERO).len() == 1);
    let durable = fs::read(&path).unwrap();
    let last = memchr::memchr_iter(b'\n', &durable).count() as u64;
    // a crashed writer's group: two whole records and part of a third,
    // never synced.
    let record = |seq: u64| {
        format!(
            "{}\n",
            json!({"seq":seq,"time":now(),"type":"meta","meta":{"title":format!("title {seq}")}})
        )
    };
    let whole = format!("{}{}", record(last + 1), record(last + 2));
    let torn = &record(last + 3)[..20];
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(format!("{whole}{torn}").as_bytes())
        .unwrap();
    // a viewer reads the whole records, synced first, and stops at the tear.
    let Attached::Dormant(dormant) = manager.attach(&id, last).unwrap() else {
        panic!("the unloaded session attached live");
    };
    assert_eq!(dormant.replay.concat(), whole.as_bytes());
    assert_eq!(dormant.next, last + 2);
    assert_eq!(manager.dormancy.syncs.load(Ordering::Relaxed), 1);
    drop(dormant);
    // a load keeps the same records and drops the tear.
    let loaded = manager.get(&id).unwrap();
    assert_eq!(loaded.info()["last_seq"], last + 2);
    assert_eq!(
        fs::read(&path).unwrap(),
        [durable, whole.into_bytes()].concat()
    );
    contiguous(&loaded.events());
    assert_eq!(
        loaded.events().last().unwrap()["meta"]["title"],
        format!("title {}", last + 2)
    );
    drop(loaded);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
