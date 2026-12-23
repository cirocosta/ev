//! exact root wait targets follow derivation, independently of inlined rows.

use std::sync::Arc;
use std::time::Duration;

use ev_live::{Folder, RowBody, RowId, SessionKey, SessionSnap, Signal};
use ev_protocol::child_id;
use serde_json::{Value, json};

struct Feed {
    folder: Folder,
    seq: u64,
}

impl Feed {
    fn new(id: &str) -> Self {
        let mut feed = Self {
            folder: Folder::for_session(&SessionKey::new("m", id), "".into()),
            seq: 0,
        };
        feed.push("session", json!({"id": id, "cwd": "/w"}));
        feed.push("turn.start", json!({"id": "t"}));
        feed.push("message", json!({"role": "user", "text": "go"}));
        feed
    }

    fn push(&mut self, kind: &str, body: Value) {
        self.seq += 1;
        let mut event = json!({"seq": self.seq, "time": "2026-11-01T12:00:00Z", "type": kind});
        event[kind.replace('.', "_")] = body;
        self.folder.apply([Signal::Event(Box::new(
            serde_json::from_value(event).expect("event"),
        ))]);
    }

    fn waits(&mut self, suffix: &str) {
        self.push(
            "approval",
            json!({"id": format!("a{suffix}"), "call_id": "shared",
            "tool": "shell", "effect": format!("effect {suffix}"), "required": true}),
        );
        self.push(
            "question",
            json!({"id": format!("q{suffix}"), "call_id": "shared",
            "questions": [{"question": format!("query {suffix}"), "options": [{"title": "yes"}]}]}),
        );
    }

    fn snap(&mut self) -> SessionSnap {
        self.folder.snapshot(Duration::ZERO)
    }
}

fn targets(snap: &SessionSnap) -> (RowId, RowId) {
    let a = snap.approval_row.expect("exact approval row");
    let q = snap.question_row.expect("exact question row");
    let approval = snap.approval.as_ref().expect("pending approval");
    let question = snap.question.as_ref().expect("pending question");
    assert!(snap.rows.iter().any(|r| r.id == a
        && matches!(&*r.body, RowBody::Approval(row)
        if row.call_id.as_ref() == approval.call_id && row.effect.as_ref() == approval.effect)));
    assert!(snap.rows.iter().any(|r| r.id == q && matches!(&*r.body, RowBody::Question(row)
        if row.call_id.as_ref() == question.call_id && row.queries[0].question.as_ref() == question.questions[0].question)));
    (a, q)
}

#[test]
fn full_replay_and_appended_waits_publish_their_actual_rows() {
    let mut replay = Feed::new("s");
    replay.waits("one");
    let initial = replay.snap();
    targets(&initial);
    let mut append = Feed::new("s");
    let before = append.snap();
    assert!(before.approval_row.is_none() && before.question_row.is_none());
    append.waits("one");
    let appended = append.snap();
    assert_eq!(targets(&initial), targets(&appended));
    assert!(!appended.full, "the append uses the incremental derivation");
}

#[test]
fn item_rebuild_settles_targets_and_a_replacement_with_equal_call_ids_is_exact() {
    let mut feed = Feed::new("s");
    let _ = feed.snap();
    feed.waits("one");
    let old = targets(&feed.snap());
    // the server settles the old waits and publishes replacements in
    // the same batch, reusing both protocol call ids.
    feed.push("decision", json!({"approval": "aone", "approved": false}));
    feed.push("answer", json!({"question": "qone", "answers": []}));
    feed.waits("two");
    let next = targets(&feed.snap());
    assert_ne!(old.0, next.0);
    assert_ne!(old.1, next.1);
    feed.push("decision", json!({"approval": "atwo", "approved": true}));
    feed.push(
        "answer",
        json!({"question": "qtwo", "answers": [{"options": [0], "text": "confirmed"}]}),
    );
    let done = feed.snap();
    assert!(done.approval_row.is_none() && done.question_row.is_none());
    assert!(done.rows.iter().any(|r| r.id == next.0
        && matches!(&*r.body, RowBody::Approval(a)
        if a.decision == ev_live::row::Decision::Approved)));
    assert!(done.rows.iter().any(|r| r.id == next.1
        && matches!(&*r.body, RowBody::Question(q)
        if q.state == ev_live::row::QuestionState::Answered)));
    feed.waits("three");
    targets(&feed.snap());
    feed.push("close", json!({}));
    let closed = feed.snap();
    assert!(closed.closed && closed.approval_row.is_none() && closed.question_row.is_none());
}

#[test]
fn a_question_gets_the_question_row_without_a_duplicate_call() {
    let mut feed = Feed::new("s");
    feed.push(
        "message",
        json!({"role": "assistant", "tool_calls": [
        {"id": "shared", "name": "ask", "arguments": {}}]}),
    );
    let before = feed.snap();
    assert!(
        !before
            .rows
            .iter()
            .any(|r| matches!(&*r.body, RowBody::Tool(t) if t.name.as_ref() == "ask"))
    );
    feed.waits("one");
    let after = feed.snap();
    targets(&after);
    assert!(
        !after
            .rows
            .iter()
            .any(|r| matches!(&*r.body, RowBody::Tool(t) if t.name.as_ref() == "ask"))
    );
}

#[test]
fn reset_retained_rows_have_no_targets_until_the_replay_derives_current_waits() {
    let mut feed = Feed::new("s");
    feed.waits("old");
    let before = feed.snap();
    let previous = targets(&before);
    feed.folder.apply([Signal::Reset]);
    let retained = feed.snap();
    assert_eq!(retained.rows.len(), before.rows.len());
    assert!(retained.rows.iter().any(|r| r.id == previous.0));
    assert!(retained.approval_row.is_none() && retained.question_row.is_none());
    feed.seq = 0;
    feed.push("session", json!({"id": "s", "cwd": "/new"}));
    let empty = feed.snap();
    assert!(empty.approval_row.is_none() && empty.question_row.is_none());
    feed.push("turn.start", json!({"id": "replayed"}));
    feed.waits("new");
    let current = targets(&feed.snap());
    assert_ne!(current.0, previous.0);
    assert_ne!(current.1, previous.1);
}

#[test]
fn inline_children_cannot_replace_root_targets_even_with_identical_protocol_objects() {
    let child = child_id("p", "spawn");
    let mut parent = Feed::new("p");
    parent.push(
        "message",
        json!({"role": "assistant", "tool_calls": [
        {"id": "spawn", "name": "subagent", "arguments": {"task": "work"}}]}),
    );
    parent.push(
        "delegation",
        json!({"action": "start", "child": child, "call": "spawn",
        "task": "work", "permissions": "ask", "status": "running"}),
    );
    parent.push(
        "message",
        json!({"role": "tool", "tool_call_id": "spawn", "text": "handle"}),
    );
    parent.waits("same");
    let before = parent.snap();
    let root = targets(&before);
    let anchor = before
        .rows
        .iter()
        .find(|r| matches!(&*r.body, RowBody::Child(_)))
        .expect("child")
        .id;
    let mut child_feed = Feed::new(&child);
    child_feed.waits("same");
    let child_snap = Arc::new(child_feed.snap());
    targets(&child_snap);
    assert_eq!(before.approval, child_snap.approval);
    assert_eq!(before.question, child_snap.question);
    let key = SessionKey::new("m", &child);
    parent.folder.inline_child(anchor, true);
    parent.folder.child_snapshot(&key, &child_snap);
    let combined = parent.snap();
    assert_eq!(targets(&combined), root);
    for row in child_snap
        .rows
        .iter()
        .filter(|r| matches!(&*r.body, RowBody::Approval(_) | RowBody::Question(_)))
    {
        let shown = combined
            .rows
            .iter()
            .find(|r| Arc::ptr_eq(&r.body, &row.body))
            .expect("inlined row");
        assert_ne!(shown.id, root.0);
        assert_ne!(shown.id, root.1);
    }
    parent.push("decision", json!({"approval": "asame", "approved": false}));
    parent.push("answer", json!({"question": "qsame", "answers": []}));
    let settled = parent.snap();
    assert!(settled.approval_row.is_none() && settled.question_row.is_none());
    assert!(settled.rows.iter().any(|r| {
        Arc::ptr_eq(
            &r.body,
            &child_snap
                .rows
                .iter()
                .find(|r| matches!(&*r.body, RowBody::Approval(_)))
                .expect("child approval")
                .body,
        )
    }));
}

#[test]
fn an_answer_the_assistant_gave_says_so() {
    let mut feed = Feed::new("s");
    let _ = feed.snap();
    feed.waits("one");
    feed.push(
        "answer",
        json!({"question": "qone", "answers": [{"text": "small"}],
            "delegated": {"session": "a".repeat(32)}}),
    );
    let snap = feed.snap();
    let answer = snap.rows.iter().find_map(|r| match &*r.body {
        RowBody::Question(q) => Some(q.queries[0].answer.to_string()),
        _ => None,
    });
    assert_eq!(answer.as_deref(), Some("From the assistant: small"));
}
