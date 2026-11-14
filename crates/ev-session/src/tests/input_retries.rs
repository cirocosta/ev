//! Retry identity includes images and structured input metadata.
use super::*;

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
    session.submit("client", sent.clone()).unwrap();
    done(&session);
    session.submit("client", sent.clone()).unwrap();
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
fn an_input_journaled_before_origins_folds_and_retries_unchanged() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = session.id();
    let task = json!({"id":new_id(),"text":"delegated work","mode":"queue"});
    let task_id = text(&task, "id").to_owned();
    {
        let mut owner = lock(&session.inner);
        for (kind, field, payload) in [
            ("input", "input", task.clone()),
            ("turn.start", "turn_start", json!({"id":"turn-one"})),
            (
                "message",
                "message",
                json!({"role":"user","text":"delegated work","input":task_id}),
            ),
            (
                "message",
                "message",
                json!({"role":"assistant","text":"done"}),
            ),
            (
                "turn.end",
                "turn_end",
                json!({"id":"turn-one","status":"done"}),
            ),
        ] {
            session
                .append(&mut owner, kind, field, payload, AppendClass::Normal)
                .unwrap();
        }
    }
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    let manager = Manager::open(private_config(root.join("sessions"))).unwrap();
    let session = manager.get(&id).unwrap();
    assert_eq!(input_events(&session)[0]["input"], task);
    assert_eq!(
        crate::peers::origin(&message_of(&session, &task_id)),
        "human"
    );
    // the parent retries the task it sent before the server learned origins.
    let parent = crate::remote_children::parent_client(&id);
    session
        .submit(&parent, serde_json::from_value(task).unwrap())
        .unwrap();
    assert_eq!(input_events(&session).len(), 1);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
