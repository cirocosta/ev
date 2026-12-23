use super::*;
use ev_protocol::async_question::{Action, Detail, Request as Operation, Status};

fn domain() -> ev_protocol::OwnerDomain {
    ev_protocol::OwnerDomain {
        server_id: ev_protocol::OwnerId::new(new_id()).unwrap(),
        account_id: ev_protocol::OwnerId::new(new_id()).unwrap(),
    }
}

fn ask_async() -> ToolCall {
    ToolCall {
        id: "question-call".into(),
        name: "ask_async".into(),
        arguments: json!({"questions":[{"question":"Who is the audience?"}]}),
    }
}

fn answer(card: &Detail) -> Operation {
    Operation {
        target: card.target.clone(),
        operation_id: new_id(),
        take_control: false,
        action: Action::Reply {
            answers: vec![ev_protocol::Reply {
                text: "test audience".into(),
                ..Default::default()
            }],
        },
    }
}

fn resume(req: &Operation, attempt: String) -> Operation {
    Operation {
        action: Action::Resume {
            interrupted_input: attempt,
        },
        operation_id: new_id(),
        ..req.clone()
    }
}

fn workerless_post(session: &Session, domain: &ev_protocol::OwnerDomain) -> Detail {
    session
        .append(
            &mut lock(&session.inner),
            "turn.start",
            "turn_start",
            json!({"id":new_id()}),
            AppendClass::Normal,
        )
        .unwrap();
    let call = ask_async();
    session
        .record(json!({"role":"assistant","tool_calls":[call]}))
        .unwrap();
    let a = session.ask_async(&call, &AtomicBool::new(false)).unwrap();
    let b = session.ask_async(&call, &AtomicBool::new(false)).unwrap();
    assert_eq!(a.text, b.text);
    let changed = ToolCall {
        arguments: json!({"questions":[{"question":"What changed?"}]}),
        ..call.clone()
    };
    assert!(
        session
            .ask_async(&changed, &AtomicBool::new(false))
            .unwrap()
            .failed
    );
    session
        .record(json!({"role":"tool","tool_call_id":call.id,"text":a.text}))
        .unwrap();
    session.questions(domain, None).unwrap().pop().unwrap()
}

#[test]
fn delegated_async_reply_binds_origin_and_target() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let card = workerless_post(&session, &domain());
    let request = answer(&card);
    let origin = format!("delegated/{}/{}", new_id(), new_id());
    let admit = |origin: &str, request: &ev_protocol::async_question::Request| {
        session
            .question_operation_locked(
                &mut lock(&session.inner),
                "assistant",
                request,
                Some(origin),
            )
            .map(|(receipt, _)| receipt)
    };
    let mut altered = request.clone();
    altered.target.lineage = new_id();
    assert!(admit(&origin, &altered).is_err());
    let receipt = admit(&origin, &request).unwrap();
    assert_eq!(admit(&origin, &request).unwrap(), receipt);
    assert!(admit("other", &request).is_err());
    assert!(session.question_operation("human", &request).is_err());
    let state = lock(&session.inner);
    assert_eq!(
        state
            .state
            .view
            .async_operation(&request.operation_id)
            .unwrap()
            .0
            .origin
            .as_deref(),
        Some(origin.as_str())
    );
    drop(state);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_listed_session_says_which_card_waits_for_a_reply() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    assert!(session.info().get("waiting_question").is_none());
    let card = workerless_post(&session, &domain());
    assert_eq!(
        session.info()["waiting_question"],
        json!({"count": 1, "text": "Who is the audience?"})
    );
    session.question_operation("human", &answer(&card)).unwrap();
    assert!(session.info().get("waiting_question").is_none());
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn replay_restores_reply_origin_after_interruption() {
    use ev_protocol::async_question::{Operation as RecordOperation, Record};

    let (root, manager, session) = fixture(&Script::new(vec![]));
    let card = workerless_post(&session, &domain());
    let request = answer(&card);
    let first_input = new_id();
    let origin = format!("delegated/{}/{}", new_id(), new_id());
    let reply = Record::Operation(RecordOperation {
        question: card.target.question.clone(),
        operation_id: request.operation_id,
        action: request.action,
        origin: Some(origin.clone()),
        input: Some(first_input.clone()),
    });
    let append = |record: &Record| {
        session
            .append(
                &mut lock(&session.inner),
                ev_protocol::async_question::EVENT,
                "async_question",
                json!(record),
                AppendClass::Normal,
            )
            .unwrap();
    };
    append(&reply);
    let reply_events: Vec<ev_protocol::Event> = session
        .events()
        .iter()
        .map(|event| serde_json::from_value(event.clone()).unwrap())
        .collect();
    let reply_replay = ev_protocol::Transcript::from_events(&reply_events);
    assert_eq!(reply_replay.state.queue()[0].from, origin);
    append(&Record::Interrupted {
        input: first_input.clone(),
        reason: "test".into(),
    });
    let resumed_input = new_id();
    append(&Record::Operation(RecordOperation {
        question: card.target.question,
        operation_id: new_id(),
        action: Action::Resume {
            interrupted_input: first_input,
        },
        origin: Some("different-resumer".into()),
        input: Some(resumed_input.clone()),
    }));
    let events: Vec<ev_protocol::Event> = session
        .events()
        .iter()
        .map(|event| serde_json::from_value(event.clone()).unwrap())
        .collect();
    let resumed = ev_protocol::Transcript::from_events(&events);
    let queued = resumed
        .state
        .queue()
        .iter()
        .find(|input| input.id == resumed_input)
        .unwrap();
    assert_eq!(queued.from, origin);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn replay_touches_one_card_and_fork_never_inherits_reply_authority() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let domain = domain();
    let card = workerless_post(&session, &domain);
    let seq = session.last_seq();
    let fork = manager.fork(&card.target.session, &new_id(), seq).unwrap();
    let op = answer(&card);
    assert_eq!(fork.questions(&domain, None).unwrap(), []);
    assert!(fork.question_operation("fork", &op).is_err());
    // The source journals its own fork receipt before the answer.
    let boundary = usize::try_from(session.last_seq()).unwrap();
    // A capture through the post and an incremental suffix use the same fold.
    let receipt = session.question_operation("source", &op).unwrap();
    session.recover(&mut lock(&session.inner)).unwrap();
    let close = Operation {
        operation_id: new_id(),
        action: Action::Close,
        ..op.clone()
    };
    session.question_operation("source", &close).unwrap();
    assert_eq!(
        session.question_operation("new client", &op).unwrap(),
        receipt
    );
    let events: Vec<ev_protocol::Event> = session
        .events()
        .iter()
        .map(|e| serde_json::from_value(e.clone()).unwrap())
        .collect();
    let mut resumed = ev_protocol::Transcript::from_events(&events[..boundary]);
    resumed.track_changes(true);
    resumed.push(&events[boundary]);
    let mut touched = Vec::new();
    resumed.take_touched(&mut touched);
    assert_eq!(touched.len(), 1);
    assert_eq!(
        resumed
            .state
            .async_card(&card.target.question)
            .unwrap()
            .status,
        Status::ReplyQueued
    );
    for e in &events[boundary + 1..] {
        resumed.push(e);
    }
    assert_eq!(
        resumed.state,
        ev_protocol::Transcript::from_events(&events).state
    );
    assert_eq!(
        resumed
            .state
            .async_card(&card.target.question)
            .unwrap()
            .status,
        Status::Closed
    );
    assert_eq!(resumed.state.outstanding_questions().count(), 0);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_reply_steers_the_running_turn_ahead_of_queued_input() {
    let blocked = ToolCall {
        id: "blocking-call".into(),
        name: "ask".into(),
        arguments: json!({"questions":[{"question":"Continue?","options":[{"title":"Yes"},{"title":"No"}]}]}),
    };
    let script = Script::new(vec![Message {
        role: "assistant".into(),
        tool_calls: vec![ask_async(), blocked],
        ..Message::default()
    }]);
    let (root, manager, session) = fixture(&script);
    session.claim("desk").unwrap();
    session.submit("desk", input("start")).unwrap();
    wait(|| session.info()["status"] == "question");
    let domain = domain();
    let card = session.questions(&domain, None).unwrap().pop().unwrap();
    assert_eq!(card.card.status, Status::Open);
    let first = Input {
        mode: "queue".into(),
        ..input("older prompt")
    };
    session.submit("desk", first.clone()).unwrap();
    let req = answer(&card);
    let receipt = session.question_operation("desk", &req).unwrap();
    let snapshot = lock(&session.inner).state.queue().to_vec();
    assert_eq!(snapshot.len(), 2);
    assert_eq!(snapshot[0].id, first.id);
    assert_eq!(Some(&snapshot[1].id), receipt.input.as_ref());
    assert_eq!(script.requests().len(), 1);
    let blocking = session.info()["question"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    session
        .answer(
            "desk",
            ev_protocol::Answer {
                question: blocking,
                answers: vec![ev_protocol::Reply {
                    options: vec![0],
                    ..Default::default()
                }],
                ..Default::default()
            },
        )
        .unwrap();
    wait(|| script.requests().len() == 3);
    done(&session);
    let sent = script.requests();
    // the turn that asked takes the reply at its next step
    let model_reply = &sent[1].messages.last().unwrap().text;
    assert!(model_reply.contains(&card.target.question) && model_reply.contains("test audience"));
    assert_eq!(sent[2].messages.last().unwrap().text, "older prompt");
    assert_eq!(session.question_operation("phone", &req).unwrap(), receipt);
    assert_eq!(session.info()["controller"], "desk");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn repair_and_repeated_interruptions_preserve_answer_and_receipts() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let domain = domain();
    let card = workerless_post(&session, &domain);
    session.claim("desk").unwrap();
    let mut req = answer(&card);
    req.take_control = true;
    let seq = session.last_seq();
    lock(&session.inner).journal.limit = Some(0);
    session.question_operation("phone", &req).unwrap_err();
    assert_eq!(session.last_seq(), seq);
    assert_eq!(session.info()["controller"], "desk");
    {
        let mut owner = lock(&session.inner);
        assert!(!owner.journal.pending());
        assert_eq!(owner.state.queue().len(), 0);
        let card = owner.state.view.async_card(&req.target.question).unwrap();
        assert_eq!(card.status, Status::Open);
        owner.journal.limit = None;
        owner.journal.fail_next_sync();
    }
    session.question_operation("phone", &req).unwrap_err();
    manager
        .archive_with(
            &session.id(),
            "desk",
            ev_protocol::ArchiveRequest {
                expected_turn: Some(String::new()),
                ..Default::default()
            },
        )
        .unwrap_err();
    assert_eq!(session.last_seq(), seq);
    assert!(!session.is_closed());
    assert!(lock(&session.inner).journal.pending());
    let mut conflict = req.clone();
    conflict.action = Action::Close;
    session.question_operation("phone", &conflict).unwrap_err();
    assert!(lock(&session.inner).journal.pending());
    let receipt = session.question_operation("phone", &req).unwrap();
    assert_eq!(session.info()["controller"], "desk");
    assert_eq!(script.requests().len(), 0);
    let read = || {
        session
            .questions(&domain, Some(&card.target.question))
            .unwrap()
            .pop()
            .unwrap()
    };
    assert_eq!(read().card.status, Status::DeliveryInterrupted);

    let later = workerless_post(&session, &domain);
    assert_ne!(later.target.question, card.target.question);
    assert_eq!(later.target.lineage, card.target.lineage);
    assert_eq!(kinds(&session.events(), "question.async"), 4);
    let first = resume(&req, receipt.input.clone().unwrap());
    let resumed = session.question_operation("desk", &first).unwrap();
    session.recover(&mut lock(&session.inner)).unwrap();
    assert_eq!(read().card.status, Status::DeliveryInterrupted);
    assert_eq!(read().card.attempt, resumed.input);
    let stale = resume(&req, receipt.input.clone().unwrap());
    session.question_operation("phone", &stale).unwrap_err();
    assert_eq!(
        session.question_operation("phone", &first).unwrap(),
        resumed
    );
    assert_eq!(session.question_operation("phone", &req).unwrap(), receipt);
    assert_eq!(script.requests().len(), 0);
    let last = resume(&req, resumed.input.clone().unwrap());
    let last_receipt = session.question_operation("desk", &last).unwrap();
    done(&session);
    assert_eq!(
        session.question_operation("phone", &last).unwrap(),
        last_receipt
    );
    let events = session.events();
    let delivered: Vec<_> = events
        .iter()
        .filter(|event| event["message"]["async_answer"]["question"] == card.target.question)
        .collect();
    assert_eq!(delivered.len(), 1);
    assert_eq!(
        delivered[0]["message"]["async_answer"]["answer"],
        req.operation_id
    );
    let requests = script.requests();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0]
            .messages
            .last()
            .unwrap()
            .text
            .contains("test audience")
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

// Re-exec the test binary so the parent can kill a real journal owner
// without running any of its shutdown or turn-finalization code.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "compare both crash seams in one fixture"
)]
fn kill_on_both_sides_of_dequeue() {
    const CHILD: &str = "EV_TEST_ASYNC_QUESTION_CRASH";
    if let Some(mode) = std::env::var_os(CHILD) {
        let (root, _manager, session) = fixture(&Script::new(vec![]));
        let card = workerless_post(&session, &domain());
        let req = answer(&card);
        let receipt = session.question_operation("first", &req).unwrap();
        if mode == "journaled" {
            let mut owner = lock(&session.inner);
            let origin = owner.state.turn.clone().unwrap();
            session
                .end_turn(&mut owner, Usage::default(), None, false)
                .unwrap();
            assert_ne!(owner.state.turn.as_deref(), Some(origin.as_str()));
            let queued = &owner.state.queue()[0];
            let message = json!({"role":"user","input":queued.id,"text":queued.text,
                "async_answer":owner.state.view.async_attempt(&queued.id)});
            session
                .append_group(
                    &mut owner,
                    vec![
                        ("turn.start", "turn_start", json!({"id":new_id()})),
                        ("message", "message", message),
                    ],
                    AppendClass::Normal,
                )
                .unwrap();
        }
        let temporary = Path::new("ready.tmp");
        fs::write(
            temporary,
            serde_json::to_vec(&(root, req, receipt)).unwrap(),
        )
        .unwrap();
        fs::rename(temporary, "ready").unwrap();
        loop {
            thread::park();
        }
    }

    for mode in ["queued", "journaled"] {
        struct KillChild(std::process::Child);
        impl Drop for KillChild {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let rendezvous = std::env::temp_dir().join(format!("ev-crash-rendezvous-{}", new_id()));
        fs::create_dir(&rendezvous).unwrap();
        let mut child = KillChild(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tests::async_questions::kill_on_both_sides_of_dequeue",
                ])
                .current_dir(&rendezvous)
                .env(CHILD, mode)
                .spawn()
                .unwrap(),
        );
        let ready = rendezvous.join("ready");
        wait(|| {
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "crash owner exited before the held boundary"
            );
            ready.exists()
        });
        child.0.kill().unwrap();
        assert!(!child.0.wait().unwrap().success());
        let (root, reply, receipt): (PathBuf, Operation, ev_protocol::async_question::Receipt) =
            serde_json::from_slice(&fs::read(ready).unwrap()).unwrap();
        fs::remove_dir_all(rendezvous).unwrap();
        let script = Script::new(vec![]);
        let mut config = private_config(root.join("sessions"));
        config.runtime = Some(Arc::new(script.clone()));
        let manager = Manager::open(config).unwrap();
        let session = manager.get(&reply.target.session).unwrap();
        assert_eq!(
            session.question_operation("second", &reply).unwrap(),
            receipt
        );
        assert!(script.requests().is_empty());
        let card = session
            .questions(&reply.target.owner, Some(&reply.target.question))
            .unwrap()
            .pop()
            .unwrap()
            .card;
        let resume = resume(&reply, receipt.input.unwrap());
        if mode == "journaled" {
            assert_eq!(card.status, Status::Journaled);
            assert!(card.delivery_uncertain);
            session.question_operation("second", &resume).unwrap_err();
            assert!(script.requests().is_empty());
        } else {
            assert_eq!(card.status, Status::DeliveryInterrupted);
            assert!(!card.delivery_uncertain);
            let other = Operation {
                operation_id: new_id(),
                ..resume.clone()
            };
            let barrier = std::sync::Barrier::new(3);
            let [first, second, third] = thread::scope(|scope| {
                [&resume, &resume, &other]
                    .map(|op| {
                        let barrier = &barrier;
                        let session = &session;
                        scope.spawn(move || {
                            barrier.wait();
                            session.question_operation("second", op)
                        })
                    })
                    .map(|join| join.join().unwrap())
            });
            assert_eq!(first.is_ok(), second.is_ok());
            assert_ne!(first.is_ok(), third.is_ok());
            if let (Ok(first), Ok(second)) = (first, second) {
                assert_eq!(first, second);
            }
            done(&session);
            let provider = script.requests();
            assert_eq!(provider.len(), 1);
            assert_eq!(
                provider[0]
                    .messages
                    .iter()
                    .filter(|m| {
                        m.role == "user"
                            && m.text.contains(&reply.target.question)
                            && m.text.contains("test audience")
                    })
                    .count(),
                1
            );
        }
        assert_eq!(
            session
                .events()
                .iter()
                .filter(|e| e["message"]["async_answer"]["question"] == reply.target.question)
                .count(),
            1
        );
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn reply_races_do_not_double_enqueue_or_reclaim_control() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let card = workerless_post(&session, &domain());
    session.claim("desk").unwrap();
    let mut req = answer(&card);
    req.take_control = true;
    let different = Operation {
        operation_id: new_id(),
        ..req.clone()
    };
    let start = std::sync::Barrier::new(9);
    let got = thread::scope(|scope| {
        let joins: Vec<_> = (0..9)
            .map(|n| {
                let start = &start;
                let s = &session;
                let op = if n == 8 { &different } else { &req };
                scope.spawn(move || {
                    start.wait();
                    s.question_operation("phone", op)
                })
            })
            .collect();
        joins
            .into_iter()
            .map(|join| join.join().unwrap())
            .collect::<Vec<_>>()
    });
    let receipt = got.iter().find_map(|r| r.as_ref().ok()).unwrap();
    assert!(
        got.iter()
            .filter_map(|r| r.as_ref().ok())
            .all(|r| r == receipt)
    );
    assert_eq!(lock(&session.inner).state.queue().len(), 1);
    assert_eq!(kinds(&session.events(), "question.async"), 2);
    session.claim("desk").unwrap();
    let winner = if receipt.operation_id == req.operation_id {
        &req
    } else {
        &different
    };
    assert_eq!(
        &session.question_operation("phone", winner).unwrap(),
        receipt
    );
    assert_eq!(session.info()["controller"], "desk");
    session.recover(&mut lock(&session.inner)).unwrap();
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
