//! A client that lost a response sends the same command again: it must
//! succeed without a second effect, and reusing an id for other content
//! must be a conflict.
use super::*;

/// A session whose model never calls `update_goal`.
fn goal_fixture() -> (PathBuf, Manager, Arc<Session>) {
    let script = Script::new(vec![]);
    let root = std::env::temp_dir().join(format!("ev-retry-test-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(script));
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
    (root, manager, session)
}

#[test]
fn session_transition_approvals_require_exact_review_and_do_not_take_control() {
    let (root, manager, session) = goal_fixture();
    session.claim("desk").unwrap();
    let append = |kind, key, body| {
        session
            .append(
                &mut lock(&session.inner),
                kind,
                key,
                body,
                AppendClass::Normal,
            )
            .unwrap();
    };
    append("turn.start", "turn_start", json!({"id":"turn"}));
    for (i, tool) in [
        ev_protocol::REQUEST_GOAL_TOOL,
        ev_protocol::REQUEST_PLAN_MODE_TOOL,
    ]
    .into_iter()
    .enumerate()
    {
        let call = format!("call-{i}");
        let approval = format!("approval-{i}");
        let effect = "Review the exact proposal.\nA second line has material terms.";
        append(
            "message",
            "message",
            json!({"role":"assistant","tool_calls":[{"id":call,"name":tool,"arguments":{}}]}),
        );
        append(
            "approval",
            "approval",
            json!({"id":approval,"call_id":call,"tool":tool,"effect":effect,"required":true}),
        );
        let decision = Decision {
            approval: approval.clone(),
            approved: true,
            reason: String::new(),
        };
        assert!(session.decide("desk", decision.clone()).is_err());
        assert!(
            session
                .decide_with_review(
                    "desk",
                    decision.clone(),
                    false,
                    Some("Review the exact proposal.")
                )
                .is_err()
        );
        assert!(
            session
                .decide_with_review("phone", decision.clone(), true, Some(effect))
                .is_err()
        );
        assert_eq!(session.info()["controller"], "desk");
        assert_eq!(session.info()["approval"]["id"], approval);
        if i == 0 {
            session
                .decide_with_review("desk", decision.clone(), false, Some(effect))
                .unwrap();
            session
                .decide_with_review("desk", decision, false, Some(effect))
                .unwrap();
        } else {
            session
                .decide(
                    "desk",
                    Decision {
                        approved: false,
                        ..decision
                    },
                )
                .unwrap();
        }
        append(
            "message",
            "message",
            json!({"role":"tool","tool_call_id":call,"text":"done"}),
        );
    }
    assert_eq!(kinds(&session.events(), "decision"), 2);
    assert!(
        session
            .events()
            .iter()
            .filter(|event| event["type"] == "decision")
            .all(|event| event["decision"].get("reviewed_effect").is_none())
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_unreviewed_retry_leaves_the_uncertain_decision_pending() {
    let (root, manager, session) = goal_fixture();
    let tool = ev_protocol::REQUEST_PLAN_MODE_TOOL;
    let effect = "Enter Plan mode.\nThe change applies after this turn.";
    session.claim("desk").unwrap();
    {
        let mut owner = lock(&session.inner);
        for (kind, key, body) in [
            ("turn.start", "turn_start", json!({"id":"turn"})),
            (
                "message",
                "message",
                json!({"role":"assistant","tool_calls":[{"id":"call","name":tool,"arguments":{}}]}),
            ),
            (
                "approval",
                "approval",
                json!({"id":"approval","call_id":"call","tool":tool,"effect":effect,"required":true}),
            ),
        ] {
            session
                .append(&mut owner, kind, key, body, AppendClass::Normal)
                .unwrap();
        }
        owner.journal.fail_next_sync();
    }
    let decision = Decision {
        approval: "approval".into(),
        approved: true,
        reason: String::new(),
    };
    session
        .decide_with_review("desk", decision.clone(), false, Some(effect))
        .unwrap_err();
    assert!(lock(&session.inner).journal.pending());

    let refused = session.decide("desk", decision.clone());
    {
        let owner = lock(&session.inner);
        assert!(
            owner.journal.pending(),
            "the unreviewed retry drained the pending write: {refused:?}"
        );
        assert_eq!(owner.state.approval.as_ref().unwrap()["id"], "approval");
        assert_eq!(owner.decision, None);
    }
    assert_eq!(refused.unwrap_err().code, ErrorCode::Conflict);

    session
        .decide_with_review("desk", decision, false, Some(effect))
        .unwrap();
    assert_eq!(kinds(&session.events(), "decision"), 1);
    assert_eq!(
        lock(&session.inner).decision,
        None,
        "replay must not wake a worker with fresh consent"
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_resubmitted_input_runs_once_and_other_content_conflicts() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let sent = input("hello");
    session.submit("client", sent.clone()).unwrap();
    done(&session);
    session.submit("client", sent.clone()).unwrap();
    assert_eq!(kinds(&session.events(), "input"), 1);
    let changed = Input {
        text: "something else".into(),
        ..sent
    };
    let error = session.submit("client", changed).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(kinds(&session.events(), "input"), 1);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_repeated_answer_succeeds_and_a_different_one_conflicts() {
    let script = Script::new(vec![
        Message {
            role: "assistant".into(),
            tool_calls: vec![ToolCall {
                id: "question-call".into(),
                name: "ask".into(),
                arguments: json!({"questions":[{"question":"Which scope?","options":[{"title":"small"},{"title":"large"}]}]}),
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
    let question = session.info()["question"]["id"].clone();
    let guard = answer_guard(&session);
    let answer = json!({"question":question,"answers":[{"text":"small","options":[]}]});
    session.answer_raw("client", answer.clone(), false).unwrap();
    let decline = ev_protocol::Answer {
        question: question.as_str().unwrap().into(),
        reason: ev_protocol::command::DECLINE_REASON.into(),
        ..Default::default()
    };
    assert_eq!(
        session
            .answer_guarded("client", decline, &guard)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    done(&session);
    session.answer_raw("client", answer, false).unwrap();
    assert_eq!(kinds(&session.events(), "answer"), 1);
    let other = json!({"question":question,"answers":[{"text":"large","options":[]}]});
    let error = session.answer_raw("client", other, false).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

fn answer_guard(session: &Session) -> ev_protocol::command::AnswerGuard {
    let owner = lock(&session.inner);
    ev_protocol::command::AnswerGuard {
        turn: owner.state.turn.clone().unwrap(),
        expected_incarnation: text(&owner.state.session, "incarnation").to_owned(),
    }
}

#[test]
fn guarded_decline_releases_the_ask_without_answering() {
    let script = Script::new(vec![Message {
        role: "assistant".into(),
        tool_calls: vec![ToolCall {
            id: "question-call".into(),
            name: "ask".into(),
            arguments: json!({"questions":[
                {"question":"Which scope?","options":[{"title":"small"},{"title":"large"}]},
                {"question":"When?","options":[{"title":"now"},{"title":"later"}]}
            ]}),
        }],
        ..Default::default()
    }]);
    let (root, manager, session) = fixture(&script);
    session.claim("client").unwrap();
    session.submit("client", input("ask a question")).unwrap();
    wait(|| session.info()["status"] == "question");
    let info = session.info();
    let guard = answer_guard(&session);
    let decline = ev_protocol::Answer {
        question: text(&info["question"], "id").into(),
        reason: ev_protocol::command::DECLINE_REASON.into(),
        ..Default::default()
    };
    let stale = ev_protocol::command::AnswerGuard {
        turn: "stale".into(),
        ..guard.clone()
    };
    assert!(
        session
            .answer_guarded("client", decline.clone(), &stale)
            .is_err()
    );
    assert!(
        session
            .answer_guarded("other", decline.clone(), &guard)
            .is_err()
    );
    session
        .answer_guarded("client", decline.clone(), &guard)
        .unwrap();
    let competing = ev_protocol::Answer {
        question: decline.question.clone(),
        answers: vec![ev_protocol::Reply::default(); 2],
        ..Default::default()
    };
    assert_eq!(
        session.answer("client", competing).unwrap_err().code,
        ErrorCode::Conflict
    );
    done(&session);
    assert!(
        session
            .answer_guarded("client", decline.clone(), &guard)
            .is_err()
    );
    let different = ev_protocol::Answer {
        reason: "withdrawn for another reason".into(),
        ..decline
    };
    // A legacy unguarded retry compares replies, not the withdrawal reason.
    session.answer("client", different).unwrap();
    let events = session.events();
    assert_eq!(kinds(&events, "answer"), 1);
    assert!(events.iter().any(|e| e["message"]["role"] == "tool"
        && e["message"]["tool_call_id"] == "question-call"
        && e["message"]["text"] == ev_protocol::command::DECLINE_REASON));
    assert!(
        script
            .requests()
            .iter()
            .skip(1)
            .any(|req| req.messages.iter().any(|message| {
                message.role == "tool"
                    && message.tool_call_id == "question-call"
                    && message.text == ev_protocol::command::DECLINE_REASON
            }))
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[allow(clippy::too_many_lines)] // one retry scenario, told in order
#[test]
fn decision_take_control_only_claims_for_a_fresh_durable_decision() {
    for (target, record) in [("question", "answer"), ("approval", "decision")] {
        let (root, manager, session) = fixture(&Script::new(vec![]));
        let sub = session.subscribe(0).unwrap();
        // use a workerless turn so an uncertain write can be repaired immediately.
        session
            .append(
                &mut lock(&session.inner),
                "turn.start",
                "turn_start",
                json!({"id":"turn"}),
                AppendClass::Normal,
            )
            .unwrap();
        let pending = |id: &str| {
            session.append(&mut lock(&session.inner), target, target,
                json!({"id":id,"call_id":"call","tool":"fixture","questions":[{"question":"Which scope?"}]}),
                AppendClass::Normal).unwrap();
        };
        let decide = |session: &Session, client, id, outcome, take_control| {
            if target == "question" {
                session.answer_with_control(
                    client,
                    ev_protocol::Answer {
                        question: id,
                        answers: if outcome {
                            vec![ev_protocol::Reply {
                                text: "small".into(),
                                ..Default::default()
                            }]
                        } else {
                            vec![]
                        },
                        reason: if outcome {
                            String::new()
                        } else {
                            "not now".into()
                        },
                        delegated: None,
                    },
                    take_control,
                )
            } else {
                session.decide_with_control(
                    client,
                    Decision {
                        approval: id,
                        approved: outcome,
                        reason: String::new(),
                    },
                    take_control,
                )
            }
        };
        let control_frames = || {
            sub.receiver
                .try_iter()
                .filter(|p| p.event["type"] == "control")
                .count()
        };
        session.claim("desk").unwrap();
        assert_eq!(control_frames(), 1);
        pending("first");
        decide(&session, "desk", "first".into(), true, false).unwrap();
        pending("replacement");
        let stale = decide(&session, "phone", "first".into(), false, true).unwrap_err();
        assert_eq!(stale.code, ErrorCode::Conflict);
        assert_eq!(session.info()[target]["id"], "replacement");
        assert_eq!(session.info()["controller"], "desk");
        assert_eq!(control_frames(), 0);
        decide(&session, "phone", "replacement".into(), false, true).unwrap();
        assert_eq!(session.info()["controller"], "phone");
        assert_eq!(control_frames(), 1);
        session.claim("desk").unwrap();
        assert_eq!(control_frames(), 1);
        decide(&session, "phone", "replacement".into(), false, true).unwrap();
        assert_eq!(session.info()["controller"], "desk");
        assert_eq!(control_frames(), 0);
        assert_eq!(kinds(&session.events(), record), 2);

        pending("uncertain");
        lock(&session.inner).journal.fail_next_sync();
        decide(&session, "phone", "uncertain".into(), true, true).unwrap_err();
        assert_eq!(session.info()["controller"], "desk");
        assert_eq!(control_frames(), 0);
        decide(&session, "phone", "uncertain".into(), false, true).unwrap_err();
        assert_eq!(session.info()[target]["id"], "uncertain");
        assert!(lock(&session.inner).journal.pending());
        assert_eq!(control_frames(), 0);
        decide(&session, "phone", "uncertain".into(), true, true).unwrap();
        assert_eq!(session.info()["controller"], "desk");
        assert_eq!(control_frames(), 0);
        assert_eq!(kinds(&session.events(), record), 3);

        let id = text(&session.info(), "id").to_owned();
        manager.shutdown().unwrap();
        drop(manager);
        let reopened = Manager::open(private_config(root.join("sessions"))).unwrap();
        let session = reopened.get(&id).unwrap();
        decide(&session, "phone", "uncertain".into(), true, true).unwrap();
        assert_eq!(session.info()["controller"], "");
        assert_eq!(kinds(&session.events(), record), 3);
        reopened.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn matching_takeover_retries_leave_mixed_pending_decisions_fenced() {
    for (target, other, record) in [
        ("question", "approval", "answer"),
        ("approval", "question", "decision"),
    ] {
        let (root, manager, session) = fixture(&Script::new(vec![]));
        session.claim("desk").unwrap();
        {
            let mut owner = lock(&session.inner);
            session
                .append(
                    &mut owner,
                    "turn.start",
                    "turn_start",
                    json!({"id":"turn"}),
                    AppendClass::Normal,
                )
                .unwrap();
            for (kind, body) in [
                (
                    "question",
                    json!({"id":"q","call_id":"ask","questions":[{"question":"Which scope?"}]}),
                ),
                (
                    "approval",
                    json!({"id":"a","call_id":"tool","tool":"fixture"}),
                ),
            ] {
                session
                    .append(&mut owner, kind, kind, body, AppendClass::Normal)
                    .unwrap();
            }
            owner.journal.fail_next_sync();
        }
        let decide = || {
            if target == "question" {
                session.answer_with_control(
                    "phone",
                    ev_protocol::Answer {
                        question: "q".into(),
                        answers: vec![ev_protocol::Reply {
                            text: "small".into(),
                            ..Default::default()
                        }],
                        reason: String::new(),
                        delegated: None,
                    },
                    true,
                )
            } else {
                session.decide_with_control(
                    "phone",
                    Decision {
                        approval: "a".into(),
                        approved: true,
                        reason: String::new(),
                    },
                    true,
                )
            }
        };
        let failure = decide().unwrap_err();
        let pending = lock(&session.inner).journal.pending_first().unwrap();
        assert_eq!(pending["type"], record);
        let seq = session.last_seq();
        let archive = ev_protocol::ArchiveRequest {
            expected_turn: Some("turn".into()),
            ..Default::default()
        };
        manager
            .archive_loaded(&session, "desk", archive, |_| {
                panic!("archive must not replay a user receipt")
            })
            .unwrap_err();
        assert_eq!(session.last_seq(), seq);
        assert_eq!(
            lock(&session.inner).journal.pending_first(),
            Some(pending.clone())
        );
        let before = session.info();
        assert_eq!(before["question"]["id"], "q");
        assert_eq!(before["approval"]["id"], "a");
        assert_eq!(before["controller"], "desk");
        let sub = session.subscribe(0).unwrap();

        assert_eq!(decide().unwrap_err(), failure, "{record}");
        let after = session.info();
        assert_eq!(after[other], before[other], "{record}");
        assert_eq!(after[target], before[target], "{record}");
        assert_eq!(after["controller"], "desk", "{record}");
        assert_eq!(lock(&session.inner).journal.pending_first(), Some(pending));
        assert_eq!(kinds(&session.events(), record), 0);
        assert!(sub.receiver.try_recv().is_err(), "{record}");
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn stale_takeovers_do_not_repair_unrelated_writes() {
    for (target, record) in [("question", "answer"), ("approval", "decision")] {
        let (root, manager, session) = fixture(&Script::new(vec![]));
        session.claim("desk").unwrap();
        {
            let mut owner = lock(&session.inner);
            session
                .append(
                    &mut owner,
                    "turn.start",
                    "turn_start",
                    json!({"id":"turn"}),
                    AppendClass::Normal,
                )
                .unwrap();
            session
                .append(
                    &mut owner,
                    target,
                    target,
                    json!({"id":"replacement","call_id":"call","tool":"fixture","questions":[{"question":"Which scope?"}]}),
                    AppendClass::Normal,
                )
                .unwrap();
        }
        lock(&session.inner).journal.fail_next_sync();
        session
            .append(
                &mut lock(&session.inner),
                "planning",
                "planning",
                json!({"enabled":true,"client":"desk"}),
                AppendClass::Normal,
            )
            .unwrap_err();
        let sub = session.subscribe(0).unwrap();
        let result = if target == "question" {
            session.answer_raw(
                "phone",
                json!({"question":"stale","reason":"not now"}),
                true,
            )
        } else {
            session.decide_with_control(
                "phone",
                Decision {
                    approval: "stale".into(),
                    approved: false,
                    reason: String::new(),
                },
                true,
            )
        };
        assert_eq!(result.unwrap_err().code, ErrorCode::Conflict);
        assert_eq!(session.info()[target]["id"], "replacement");
        assert_eq!(session.info()["controller"], "desk");
        assert_eq!(kinds(&session.events(), record), 0);
        assert!(lock(&session.inner).journal.pending());
        assert!(sub.receiver.try_recv().is_err());
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn a_repeated_goal_set_starts_one_goal() {
    let (root, manager, session) = goal_fixture();
    let id = new_id();
    let set = json!({"action":"set","id":id,"objective":"Run the check"});
    session.goal("client", set.clone()).unwrap();
    session.goal("client", set).unwrap();
    let events = session.events();
    assert_eq!(kinds(&events, "goal"), 1);
    assert_eq!(session.info()["goal"]["id"], json!(id));
    let other = json!({"action":"set","id":id,"objective":"Something else"});
    let error = session.goal("client", other).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_goal_retry_compares_the_original_objective_and_budget() {
    let (root, manager, session) = goal_fixture();
    let set = json!({"action":"set","id":new_id(),"objective":"Run the check","token_budget":20});
    session.goal("client", set.clone()).unwrap();
    let mut other = set.clone();
    other["token_budget"] = json!(30);
    assert_eq!(
        session.goal("client", other).unwrap_err().code,
        ErrorCode::Conflict
    );
    session
        .goal(
            "client",
            json!({"action":"edit","objective":"Run the next check","token_budget":40}),
        )
        .unwrap();
    session.goal("client", set.clone()).unwrap();
    assert_eq!(kinds(&session.events(), "goal"), 2);
    assert_eq!(session.info()["goal"]["objective"], "Run the next check");
    session.goal("client", json!({"action":"clear"})).unwrap();
    session.goal("client", set).unwrap();
    assert_eq!(session.info()["goal"]["status"], "cleared");
    assert_eq!(kinds(&session.events(), "goal"), 3);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn repeated_goal_pauses_and_clears_record_once() {
    let (root, manager, session) = goal_fixture();
    let set = json!({"action":"set","id":new_id(),"objective":"Run the check"});
    session.goal("client", set).unwrap();
    for action in ["pause", "pause", "clear", "clear"] {
        session.goal("client", json!({"action":action})).unwrap();
    }
    let actions: Vec<_> = session
        .events()
        .iter()
        .filter(|e| text(e, "type") == "goal")
        .map(|e| text(&e["goal"], "action").to_owned())
        .collect();
    assert_eq!(actions, ["set", "pause", "clear"]);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_retried_create_must_ask_for_the_same_session() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let id = text(&session.info(), "id").to_owned();
    let settings = Settings {
        provider: "test".into(),
        model: "test-model".into(),
        permissions: "full-access".into(),
        ..Settings::default()
    };
    let cwd = root.to_str().unwrap();
    let again = manager
        .create(&id, cwd, vec![], settings.clone(), None)
        .unwrap();
    assert!(Arc::ptr_eq(&again, &session));
    let elsewhere = root.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let error = manager
        .create(&id, elsewhere.to_str().unwrap(), vec![], settings, None)
        .err()
        .unwrap();
    assert_eq!(error.code, ErrorCode::Conflict);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn creation_retry_checks_parent_machine_even_after_the_directory_is_gone() {
    let root = std::env::temp_dir().join(format!("ev-create-{}", new_id()));
    let cwd = root.join("workspace");
    fs::create_dir_all(&cwd).unwrap();
    let mut config = private_config(root.join("sessions"));
    config.machine = Some(Arc::new(|| "here".into()));
    let parent_id = new_id();
    let child_id = new_id();
    let create = |manager: &Manager, id: &str, machine: &str| {
        let parent = Parent {
            session: parent_id.clone(),
            call: "call".into(),
            machine: machine.into(),
        };
        manager.create(
            id,
            cwd.to_str().unwrap(),
            vec![],
            settings_for_test(),
            Some(parent),
        )
    };
    let manager = Manager::open(config.clone()).unwrap();
    manager
        .create(
            &parent_id,
            cwd.to_str().unwrap(),
            vec![],
            settings_for_test(),
            None,
        )
        .unwrap();
    let local_child = new_id();
    create(&manager, &local_child, "").unwrap();
    create(&manager, &local_child, "HERE").unwrap();
    create(&manager, &child_id, "remote-a").unwrap();
    fs::remove_dir(&cwd).unwrap();
    let check = |manager: &Manager| {
        create(manager, &child_id, "REMOTE-A").unwrap();
        let wrong = create(manager, &child_id, "remote-b").err().unwrap();
        assert_eq!(wrong.code, ErrorCode::Conflict);
        let missing = create(manager, &new_id(), "remote-a").err().unwrap();
        assert_eq!(missing.code, ErrorCode::Invalid);
    };
    check(&manager);
    manager.shutdown().unwrap();
    drop(manager);
    let reopened = Manager::open(config).unwrap();
    check(&reopened);
    reopened.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_resume_that_names_its_prompt_queues_it_once() {
    let (root, manager, session) = goal_fixture();
    let set = json!({"action":"set","id":new_id(),"objective":"Run the check"});
    session.goal("client", set).unwrap();
    session.goal("client", json!({"action":"pause"})).unwrap();
    done(&session);
    let input = new_id();
    let resume = json!({"action":"resume","input":input});
    session.goal("client", resume.clone()).unwrap();
    done(&session);
    session.goal("client", resume).unwrap();
    let events = session.events();
    let resumes = events
        .iter()
        .filter(|e| text(e, "type") == "goal" && e["goal"]["action"] == "resume")
        .count();
    assert_eq!(resumes, 1);
    assert_eq!(
        events
            .iter()
            .filter(|e| text(e, "type") == "input" && e["input"]["id"] == json!(input))
            .count(),
        1
    );
    // the server wraps the objective in its own words.
    let delivered = events
        .iter()
        .find(|e| e["message"]["input"] == json!(input))
        .unwrap();
    assert_eq!(crate::peers::origin(&delivered["message"]), "goal");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
