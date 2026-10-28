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
