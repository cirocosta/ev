//! Retry identity includes images and structured input metadata.
use super::*;
use ev_protocol::command::SubmitOptions;

fn plan_guard(lineage: &str, selected: Option<bool>) -> SubmitOptions<'_> {
    SubmitOptions {
        plan_lineage: Some(lineage),
        expected_planning: selected,
        ..Default::default()
    }
}

#[test]
fn a_review_without_summary_is_recorded_and_delivered_once() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let mut sent = input("");
    sent.review = Some(ev_protocol::Review {
        summary: String::new(),
        comments: vec![ev_protocol::Comment {
            kind: ev_protocol::COMMENT_TEXT.into(),
            anchor: "text:turn:0:0".into(),
            location: "Your previous answer".into(),
            quote: "original claim".into(),
            comment: "Please correct this claim".into(),
            ..Default::default()
        }],
    });
    session.submit("client", sent.clone()).unwrap();
    assert_eq!(
        session
            .events()
            .iter()
            .filter(|e| e["type"] == "input")
            .count(),
        1
    );
    done(&session);
    let requests = script.requests();
    assert!(requests[0].messages.iter().any(|m| m.role == "user"
        && m.text.contains("Please correct this claim")
        && m.text.contains("original claim")));
    session.submit("client", sent).unwrap();
    assert_eq!(
        session
            .events()
            .iter()
            .filter(|e| e["type"] == "input")
            .count(),
        1
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

fn review_comment() -> ev_protocol::Comment {
    ev_protocol::Comment {
        kind: ev_protocol::COMMENT_TEXT.into(),
        comment: "Please correct this claim".into(),
        ..Default::default()
    }
}

#[test]
fn review_summary_is_canonical_and_old_summary_only_retries_are_accepted() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let mut sent = input("historical raw summary");
    sent.review = Some(ev_protocol::Review {
        summary: "Review summary".into(),
        comments: vec![review_comment()],
    });
    append_event(&session, "input", "input", json!(sent));
    session.submit("client", sent.clone()).unwrap();
    assert_eq!(
        session
            .events()
            .iter()
            .filter(|e| e["type"] == "input")
            .count(),
        1
    );
    sent.review.as_mut().unwrap().comments[0].comment = "Changed comment".into();
    assert_eq!(
        session.submit("client", sent).unwrap_err().code,
        ErrorCode::Conflict
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn review_summary_and_comments_reach_the_provider() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let mut sent = input("not the canonical summary");
    sent.review = Some(ev_protocol::Review {
        summary: "Review summary".into(),
        comments: vec![review_comment()],
    });
    session.submit("client", sent.clone()).unwrap();
    done(&session);
    assert!(
        script.requests()[0]
            .messages
            .iter()
            .any(|m| m.role == "user"
                && m.text.contains("Review summary")
                && m.text.contains("Please correct this claim")
                && !m.text.contains("not the canonical summary"))
    );
    session.submit("client", sent).unwrap();
    assert_eq!(
        session
            .events()
            .iter()
            .filter(|e| e["type"] == "input")
            .count(),
        1
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn invalid_or_oversized_rendered_reviews_are_rejected_before_recording() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let mut sent = input("");
    sent.review = Some(ev_protocol::Review::default());
    assert_eq!(
        session.submit("client", sent.clone()).unwrap_err().code,
        ErrorCode::Invalid
    );
    let comment = ev_protocol::Comment {
        quote: "q".repeat(8192),
        comment: "c".repeat(8192),
        suggestion: "s".repeat(8192),
        ..review_comment()
    };
    let review = ev_protocol::Review {
        comments: vec![comment; 50],
        ..Default::default()
    };
    assert!(review.text().len() > ev_protocol::MAX_INPUT_TEXT);
    sent.review = Some(review);
    assert_eq!(
        session.submit("client", sent).unwrap_err().code,
        ErrorCode::Invalid
    );
    assert!(!session.events().iter().any(|e| e["type"] == "input"));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_retried_image_input_succeeds_and_changed_metadata_conflicts() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff\x21\xf9\x04\x01\x00\x00\x00\x00\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x44\x01\x00\x3b";
    let mut sent = input("look at this");
    sent.attachments
        .push(serde_json::from_value(session.put_blob(gif).unwrap()).unwrap());
    let first = session
        .submit_receipt("client", sent.clone(), None)
        .unwrap()
        .unwrap();
    done(&session);
    fs::remove_file(
        session
            .blob_directory()
            .join(&sent.attachments[0].reference),
    )
    .unwrap();
    assert_eq!(
        session
            .submit_receipt("client", sent.clone(), None)
            .unwrap(),
        Some(first)
    );
    assert_eq!(
        session
            .events()
            .iter()
            .filter(|e| e["type"] == "input")
            .count(),
        1
    );
    sent.attachments[0].name = "another name".into();
    assert_eq!(
        session.submit("client", sent).unwrap_err().code,
        ErrorCode::Conflict
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn reusing_an_input_id_with_different_review_or_resume_conflicts() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let sent = input("check this");
    session.submit("client", sent.clone()).unwrap();
    done(&session);
    let mut changed = sent.clone();
    changed.review = Some(ev_protocol::Review {
        summary: "new review".into(),
        comments: vec![review_comment()],
    });
    assert_eq!(
        session.submit("client", changed).unwrap_err().code,
        ErrorCode::Conflict
    );
    let mut changed = sent;
    changed.resume = Some("another turn".into());
    assert_eq!(
        session.submit("client", changed).unwrap_err().code,
        ErrorCode::Conflict
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// A session whose last turn ended with a failed compaction.
fn paused(session: &Session, turn: &str) {
    for (kind, field, value) in [
        ("turn.start", "turn_start", json!({"id":turn})),
        (
            "turn.end",
            "turn_end",
            json!({"id":turn,"status":"failed","error":"compaction failed","reason":"compaction"}),
        ),
    ] {
        append_event(session, kind, field, value);
    }
    let owner = lock(&session.inner);
    assert_eq!(owner.state.view.compaction_paused.as_deref(), Some(turn));
}

#[test]
fn ordinary_input_clears_a_compaction_pause_and_runs() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    paused(&session, "stuck");
    let mut sent = input("try something else");
    sent.mode = "queue".into();
    session.submit("client", sent).unwrap();
    wait(|| !lock(&script.requests).is_empty());
    assert!(lock(&session.inner).state.view.compaction_paused.is_none());
    // the pause is gone, so there is nothing left to resume.
    let mut sent = input("Continue from where you stopped.");
    sent.resume = Some("stuck".into());
    assert_eq!(
        session.submit("client", sent).unwrap_err().code,
        ErrorCode::Conflict
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn only_a_resume_of_the_paused_turn_runs_and_its_retry_is_accepted() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    paused(&session, "stuck");
    let mut sent = input("Continue from where you stopped.");
    sent.resume = Some("another turn".into());
    assert_eq!(
        session.submit("client", sent.clone()).unwrap_err().code,
        ErrorCode::Conflict
    );
    sent.resume = Some("stuck".into());
    session.submit("client", sent.clone()).unwrap();
    assert!(lock(&session.inner).state.view.compaction_paused.is_none());
    wait(|| !lock(&script.requests).is_empty());
    session.submit("client", sent).unwrap();
    let inputs = session.events();
    assert_eq!(inputs.iter().filter(|e| e["type"] == "input").count(), 1);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

fn input_events(session: &Session) -> Vec<Value> {
    session
        .events()
        .into_iter()
        .filter(|e| e["type"] == "input")
        .collect()
}

#[test]
fn input_id_binds_command_kind_across_restart() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    session.planning("client", true).unwrap();
    let lineage = lock(&session.inner).journal.lineage.clone();
    let ordinary = input("ordinary request");
    let plan = input("plan request");
    let ordinary_receipt = session
        .submit_receipt("client", ordinary.clone(), None)
        .unwrap()
        .unwrap();
    wait_for_input_turn(&session, &ordinary.id);
    let plan_receipt = session
        .submit_receipt("client", plan.clone(), plan_guard(&lineage, None))
        .unwrap()
        .unwrap();
    wait_for_input_turn(&session, &plan.id);
    let id = session.id();

    let check = |session: &Arc<Session>| {
        let lineage = lock(&session.inner).journal.lineage.clone();
        let before = input_events(session).len();
        assert_eq!(
            session
                .submit_receipt("client", ordinary.clone(), None)
                .unwrap()
                .unwrap()
                .seq,
            ordinary_receipt.seq
        );
        assert_eq!(
            session
                .submit_receipt("client", plan.clone(), plan_guard(&lineage, None))
                .unwrap()
                .unwrap()
                .seq,
            plan_receipt.seq
        );
        for error in [
            session
                .submit_receipt("client", plan.clone(), None)
                .unwrap_err(),
            session
                .submit_receipt("client", ordinary.clone(), plan_guard(&lineage, None))
                .unwrap_err(),
            session
                .submit_receipt(
                    "client",
                    Input {
                        text: "changed".into(),
                        ..ordinary.clone()
                    },
                    None,
                )
                .unwrap_err(),
            session
                .submit_receipt(
                    "client",
                    Input {
                        mode: "queue".into(),
                        ..plan.clone()
                    },
                    plan_guard(&lineage, None),
                )
                .unwrap_err(),
        ] {
            assert_eq!(error.code, ErrorCode::Conflict);
            assert_eq!(error.reason, Some("input_id_conflict"));
        }
        let wrong_lineage = session
            .submit_receipt("client", plan.clone(), plan_guard("other", None))
            .unwrap_err();
        assert_eq!(wrong_lineage.code, ErrorCode::Conflict);
        assert_ne!(wrong_lineage.reason, Some("input_id_conflict"));
        assert_eq!(input_events(session).len(), before);
    };
    check(&session);
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(script));
    config.user_home = root.clone();
    config.config_directory = root.join("home");
    let manager = Manager::open(config).unwrap();
    let session = manager.get(&id).unwrap();
    check(&session);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn staged_plan_input_checks_the_selection_only_on_first_admission() {
    for selected in [false, true] {
        let (root, manager, session) = fixture(&Script::new(vec![]));
        if selected {
            session.planning("client", true).unwrap();
        }
        let lineage = lock(&session.inner).journal.lineage.clone();
        let mut sent = input("staged draft");
        sent.mode = "queue".into();
        let before = session.last_seq();
        let error = session
            .submit_receipt(
                "client",
                sent.clone(),
                plan_guard(&lineage, Some(!selected)),
            )
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(session.last_seq(), before);
        let receipt = session
            .submit_receipt("client", sent.clone(), plan_guard(&lineage, Some(selected)))
            .unwrap();
        done(&session);
        session.planning("client", !selected).unwrap();
        assert_eq!(
            session
                .submit_receipt("client", sent, plan_guard(&lineage, Some(selected)))
                .unwrap(),
            receipt
        );
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn pending_input_id_binds_command_kind() {
    for plan_only in [false, true] {
        let (root, manager, session) = fixture(&Script::new(vec![]));
        session.planning("client", true).unwrap();
        let lineage = lock(&session.inner).journal.lineage.clone();
        let sent = input("pending");
        lock(&session.inner).journal.fail_next_sync();
        let failed = if plan_only {
            session.submit_receipt("client", sent.clone(), plan_guard(&lineage, None))
        } else {
            session.submit_receipt("client", sent.clone(), None)
        };
        assert_eq!(failed.unwrap_err().code, ErrorCode::Unavailable);
        let mismatch = if plan_only {
            session.submit_receipt("client", sent.clone(), None)
        } else {
            session.submit_receipt("client", sent.clone(), plan_guard(&lineage, None))
        }
        .unwrap_err();
        assert_eq!(mismatch.code, ErrorCode::Conflict);
        assert_eq!(mismatch.reason, Some("input_id_conflict"));
        assert!(lock(&session.inner).journal.pending());
        let repaired = if plan_only {
            let error = session
                .submit_receipt("client", sent.clone(), plan_guard(&lineage, None))
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::Conflict);
            assert_ne!(error.reason, Some("input_id_conflict"));
            let current = lock(&session.inner).journal.lineage.clone();
            session.submit_receipt("client", sent.clone(), plan_guard(&current, None))
        } else {
            session.submit_receipt("client", sent.clone(), None)
        };
        let receipt = repaired.unwrap().unwrap();
        assert_eq!(session.event(receipt.seq).unwrap()["input"]["id"], sent.id);
        assert_eq!(input_events(&session).len(), 1);
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

fn message_of(session: &Session, input: &str) -> Value {
    session
        .events()
        .into_iter()
        .find(|e| e["message"]["input"] == input)
        .unwrap()["message"]
        .clone()
}

#[test]
fn a_remote_parents_task_is_not_a_persons_and_its_retry_is_the_same() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    // a remote parent submits over the wire as this client.
    let parent = crate::remote_children::parent_client(&session.id());
    let task = input("delegated work");
    session.submit(&parent, task.clone()).unwrap();
    done(&session);
    assert_eq!(
        crate::peers::origin(&message_of(&session, &task.id)),
        "parent"
    );
    session.submit(&parent, task).unwrap();
    assert_eq!(input_events(&session).len(), 1);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_retry_from_another_origin_is_refused_without_mutation() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let task = input("delegated work");
    session.submit("human", task.clone()).unwrap();
    done(&session);
    let before = session.events();
    // the server records who wrote an input; a parent cannot claim a human's id.
    let parent = crate::remote_children::parent_client(&session.id());
    let error = session.submit(&parent, task).unwrap_err();
    assert_eq!(error.code, crate::ErrorCode::Conflict);
    assert_eq!(session.events(), before);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn compact_retry_uses_durable_identity_before_provider_checks() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let sent = Input {
        id: new_id(),
        mode: "queue".into(),
        compact: true,
        ..Default::default()
    };
    append_event(&session, "input", "input", json!(sent));
    let seq = lock(&session.inner)
        .state
        .view
        .input_source(&sent.id)
        .unwrap();
    lock(&session.inner).state.view.session.settings.provider = "missing-provider".into();
    let receipt = session
        .submit_receipt("client", sent, None)
        .unwrap()
        .unwrap();
    assert_eq!(receipt.seq, seq);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn pending_image_retry_repairs_before_reading_missing_blob() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff\x21\xf9\x04\x01\x00\x00\x00\x00\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x44\x01\x00\x3b";
    let mut sent = input("look");
    sent.attachments
        .push(serde_json::from_value(session.put_blob(gif).unwrap()).unwrap());
    lock(&session.inner).journal.fail_next_sync();
    assert_eq!(
        session
            .submit_receipt("client", sent.clone(), None)
            .unwrap_err()
            .code,
        ErrorCode::Unavailable
    );
    assert_eq!(
        session.input_status(&sent.id).unwrap_err().code,
        ErrorCode::Unavailable
    );
    let error = session
        .submit_receipt("client", sent.clone(), Some("other"))
        .unwrap_err();
    assert_eq!(error.reason, Some("input_incarnation_mismatch"));
    lock(&session.inner).controller = "other".into();
    assert_eq!(
        session
            .submit_receipt("client", sent.clone(), None)
            .unwrap_err()
            .code,
        ErrorCode::NotController
    );
    lock(&session.inner).controller.clear();
    let mut changed = sent.clone();
    changed.text = "different".into();
    assert_eq!(
        session
            .submit_receipt("client", changed, None)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    assert!(lock(&session.inner).journal.pending());
    fs::remove_file(
        session
            .blob_directory()
            .join(&sent.attachments[0].reference),
    )
    .unwrap();
    let receipt = session
        .submit_receipt("client", sent.clone(), None)
        .unwrap()
        .unwrap();
    assert_eq!(session.input_status(&sent.id).unwrap().seq, receipt.seq);
    assert_eq!(session.event(receipt.seq).unwrap()["input"]["id"], sent.id);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn pending_compaction_retry_repairs_before_provider_checks() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let sent = Input {
        id: new_id(),
        mode: "queue".into(),
        compact: true,
        ..Default::default()
    };
    {
        let mut owner = lock(&session.inner);
        owner.journal.fail_next_sync();
        assert!(
            session
                .append(
                    &mut owner,
                    "input",
                    "input",
                    json!(sent),
                    AppendClass::Normal
                )
                .is_err()
        );
        owner.state.view.session.settings.provider = "missing-provider".into();
    }
    let receipt = session
        .submit_receipt("client", sent.clone(), None)
        .unwrap()
        .unwrap();
    assert_eq!(session.input_status(&sent.id).unwrap().seq, receipt.seq);
    assert_eq!(session.event(receipt.seq).unwrap()["input"]["id"], sent.id);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn takeover_input_refuses_stale_turn_and_never_reclaims_on_replay() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    session.claim("desk").unwrap();
    append_event(
        &session,
        "turn.start",
        "turn_start",
        json!({"id":"current"}),
    );
    let incarnation = session.info()["incarnation"].as_str().unwrap().to_owned();
    let options = SubmitOptions {
        expected_incarnation: Some(&incarnation),
        take_control: true,
        ..Default::default()
    };
    let mut sent = input("change course");
    sent.turn = Some("stale".into());
    let before = session.last_seq();
    assert_eq!(
        session
            .submit_receipt("phone", sent.clone(), options)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    assert_eq!(session.last_seq(), before);
    assert_eq!(session.info()["controller"], "desk");
    sent.turn = Some("current".into());
    let receipt = session
        .submit_receipt("phone", sent.clone(), options)
        .unwrap()
        .unwrap();
    assert_eq!(session.info()["controller"], "phone");
    session.claim("desk").unwrap();
    assert_eq!(
        session.submit_receipt("phone", sent, options).unwrap(),
        Some(receipt)
    );
    assert_eq!(session.info()["controller"], "desk");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn takeover_input_does_not_repair_a_pending_write() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    session.claim("desk").unwrap();
    let incarnation = session.info()["incarnation"].as_str().unwrap().to_owned();
    let options = SubmitOptions {
        expected_incarnation: Some(&incarnation),
        take_control: true,
        ..Default::default()
    };
    let mut sent = input("pending");
    sent.mode = "queue".into();
    lock(&session.inner).journal.fail_next_sync();
    assert_eq!(
        session
            .submit_receipt("phone", sent.clone(), options)
            .unwrap_err()
            .code,
        ErrorCode::Unavailable
    );
    assert_eq!(session.info()["controller"], "desk");
    assert!(lock(&session.inner).journal.pending());
    assert_eq!(
        session
            .submit_receipt("phone", sent.clone(), options)
            .unwrap_err()
            .code,
        ErrorCode::Unavailable
    );
    assert!(lock(&session.inner).journal.pending());
    assert_eq!(session.info()["controller"], "desk");
    let receipt = session.submit_receipt("desk", sent, None).unwrap().unwrap();
    assert_eq!(session.event(receipt.seq).unwrap()["type"], "input");
    assert_eq!(session.info()["controller"], "desk");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
