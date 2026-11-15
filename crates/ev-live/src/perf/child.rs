//! The case of a child session shown inside a long parent.

use std::sync::Arc;
use std::time::Duration;

use ev_gauge::Run;
use ev_protocol::Event;
use serde_json::{Value, json};

use crate::directory::SessionKey;
use crate::firehose::journal::Journal;
use crate::row::RowBody;
use crate::session::Folder;
use crate::source::Signal;

fn event(seq: u64, kind: &str, payload: &Value) -> Signal {
    let mut value = json!({"seq": seq, "time": "2026-10-18T12:00:00+02:00", "type": kind});
    value[kind] = payload.clone();
    let event: Event = serde_json::from_value(value).unwrap_or_else(|e| panic!("{kind}: {e}"));
    Signal::Event(Box::new(event))
}

/// One event of a child session, into a parent of 100,000 rows that
/// shows the child under its call, and the snapshot that publishes the
/// splice. The cost must follow the child's event, not the parent's rows.
pub(super) fn child_update(run: &mut Run) {
    let id = "parent";
    let mut journal = Journal::new(17, id, "/work").shaped(70_000, 2);
    let mut parent = Folder::for_session(&SessionKey::new("m", id), "".into());
    parent.apply(vec![Signal::Connected]);
    let mut batch = Vec::with_capacity(1100);
    // four events open the turn; each round is two: stay inside it.
    while journal.seq() < 120_000 {
        journal.step(&mut batch, false);
        if batch.len() >= 1024 {
            parent.apply(std::mem::take(&mut batch));
        }
    }
    parent.apply(batch);
    // the turn delegates to a child.
    let child_id = ev_protocol::child_id(id, "spawn");
    let mut seq = journal.seq();
    let mut next = |kind: &str, payload: Value| {
        seq += 1;
        event(seq, kind, &payload)
    };
    parent.apply(vec![
        next(
            "message",
            json!({"role": "assistant", "tool_calls": [{"id": "spawn", "name": "subagent",
                "arguments": {"task": "work"}}]}),
        ),
        next(
            "delegation",
            json!({"action": "start", "child": child_id, "call": "spawn", "task": "work",
                "permissions": "ask", "status": "running"}),
        ),
        next(
            "message",
            json!({"role": "tool", "tool_call_id": "spawn", "text": "handle"}),
        ),
    ]);
    let before = parent.snapshot(Duration::ZERO);
    assert!(before.rows.len() >= 100_000, "{} rows", before.rows.len());
    let call = before
        .rows
        .range(before.rows.len() - 100..before.rows.len())
        .find(|row| matches!(&*row.body, RowBody::Child(_)))
        .map(|row| row.id)
        .expect("the Child row");

    let key = SessionKey::new("m", &child_id);
    let mut child = Folder::for_session(&key, "".into());
    child.apply(vec![
        Signal::Connected,
        event(
            1,
            "session",
            &json!({"id": child_id, "cwd": "/work", "parent": {"session": id, "call": "spawn"}}),
        ),
        event(2, "turn.start", &json!({"id": "ct"})),
        event(
            3,
            "message",
            &json!({"role": "user", "text": "the child's task"}),
        ),
    ]);
    let first = Arc::new(child.snapshot(Duration::ZERO));
    parent.inline_child(call, true);
    assert_eq!(parent.take_actions().len(), 1);
    parent.child_snapshot(&key, &first);
    let open = parent.snapshot(Duration::ZERO);
    assert_eq!(open.rows.len(), before.rows.len() + first.rows.len());
    drop((before, open));

    let events: Vec<Vec<Signal>> = (0..300u64)
        .map(|at| {
            vec![event(
                4 + at,
                "message",
                &json!({"role": "assistant", "text": format!("step {at} of the child")}),
            )]
        })
        .collect();
    for one in events {
        let published = run.sample(|| {
            child.apply(one);
            let snap = Arc::new(child.snapshot(Duration::ZERO));
            parent.child_snapshot(&key, &snap);
            parent.snapshot(Duration::ZERO)
        });
        assert!(!published.full, "a child event is not a rebuild");
        drop(published);
    }
}
