//! Retry identity includes images and structured input metadata.
use super::*;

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
        ..Default::default()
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
    let mut owner = lock(&session.inner);
    for (kind, field, value) in [
        ("turn.start", "turn_start", json!({"id":turn})),
        (
            "turn.end",
            "turn_end",
            json!({"id":turn,"status":"failed","error":"compaction failed","reason":"compaction"}),
        ),
    ] {
        session
            .append(&mut owner, kind, field, value, AppendClass::Normal)
            .unwrap();
    }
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
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_resume_naming_another_turn_is_refused_while_paused() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    paused(&session, "stuck");
    let mut sent = input("continue");
    sent.resume = Some("another turn".into());
    assert_eq!(
        session.submit("client", sent).unwrap_err().code,
        ErrorCode::Conflict
    );
    let mut sent = input("continue");
    sent.resume = Some("stuck".into());
    session.submit("client", sent).unwrap();
    wait(|| !lock(&script.requests).is_empty());
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_resume_is_refused_once_other_input_cleared_the_pause() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    paused(&session, "stuck");
    session
        .submit("client", input("try something else"))
        .unwrap();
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
fn a_retried_resume_is_accepted_after_it_cleared_the_pause() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    paused(&session, "stuck");
    let mut sent = input("Continue from where you stopped.");
    sent.resume = Some("stuck".into());
    session.submit("client", sent.clone()).unwrap();
    assert!(lock(&session.inner).state.view.compaction_paused.is_none());
    session.submit("client", sent).unwrap();
    let inputs = session.events();
    assert_eq!(inputs.iter().filter(|e| e["type"] == "input").count(), 1);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
