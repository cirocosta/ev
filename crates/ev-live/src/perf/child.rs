//! The case of a child session shown inside a long parent.

use std::sync::Arc;
use std::time::Duration;

use ev_gauge::Run;
use ev_protocol::Event;
use serde_json::{Value, json};

use crate::directory::SessionKey;
use crate::firehose::journal::Journal;
use crate::row::RowBody;
use crate::session::{Folder, SessionSnap};
use crate::source::Signal;

fn event(seq: u64, kind: &str, payload: &Value) -> Signal {
    let mut value = json!({"seq": seq, "time": "2026-10-18T12:00:00+02:00", "type": kind});
    value[kind] = payload.clone();
    let event: Event = serde_json::from_value(value).unwrap_or_else(|e| panic!("{kind}: {e}"));
    Signal::Event(Box::new(event))
}

fn delegate(parent: &mut Folder, id: &str, call: &str, seq: u64) -> SessionKey {
    let child = ev_protocol::child_id(id, call);
    parent.apply([
        event(seq + 1, "message", &json!({"role": "assistant", "tool_calls": [{"id": call, "name": "subagent", "arguments": {"task": "work"}}]})),
        event(seq + 2, "delegation", &json!({"action": "start", "child": child, "call": call, "task": "work", "permissions": "ask", "status": "running"})),
        event(seq + 3, "message", &json!({"role": "tool", "tool_call_id": call, "text": "handle"})),
    ]);
    SessionKey::new("m", &child)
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
    let key = delegate(&mut parent, id, "spawn", journal.seq());
    let before = parent.snapshot(Duration::ZERO);
    assert!(before.rows.len() >= 100_000, "{} rows", before.rows.len());
    let call = before
        .rows
        .range(before.rows.len() - 100..before.rows.len())
        .find(|row| matches!(&*row.body, RowBody::Child(_)))
        .map(|row| row.id)
        .expect("the Child row");

    let mut child = Folder::for_session(&key, "".into());
    child.apply(vec![
        Signal::Connected,
        event(
            1,
            "session",
            &json!({"id": key.id, "cwd": "/work", "parent": {"session": id, "call": "spawn"}}),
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

/// Only time the parent's publication: each open child has already routed a
/// fresh generation, and none of those generations changed the rows.
pub(super) fn copublish(run: &mut Run) {
    let (mut parent, mut children, open) = open_children(1024);
    for _ in 0..100 {
        for (key, child) in children.iter_mut().rev() {
            parent.child_snapshot(key, &Arc::new(child.snapshot(Duration::ZERO)));
        }
        let shown = run.sample(|| parent.snapshot(Duration::ZERO));
        assert!(!shown.full && shown.changes.is_empty());
        assert_eq!(shown.rows.len(), open.rows.len());
    }
}

/// Route fresh snapshots in reverse slot order. Neither child folding nor
/// the parent's publication belongs in the measured interval.
pub(super) fn route(run: &mut Run) {
    let (mut parent, mut children, _) = open_children(256);
    for _ in 0..100 {
        let inputs: Vec<_> = children
            .iter_mut()
            .rev()
            .map(|(key, child)| (key.clone(), Arc::new(child.snapshot(Duration::ZERO))))
            .collect();
        run.sample(|| {
            for (key, snap) in &inputs {
                parent.child_snapshot(key, snap);
            }
        });
        assert!(parent.has_pending());
        drop(parent.snapshot(Duration::ZERO));
    }
}

fn open_children(count: usize) -> (Folder, Vec<(SessionKey, Folder)>, SessionSnap) {
    let mut journal = Journal::new(17, "parent", "/work");
    let mut parent = Folder::for_session(&SessionKey::new("m", "parent"), "".into());
    let mut batch = Vec::new();
    while journal.seq() < 4 {
        journal.step(&mut batch, false);
    }
    parent.apply(batch);
    let mut children = Vec::with_capacity(count);
    let mut seq = journal.seq();
    for i in 0..count {
        let call = format!("spawn{i}");
        let key = delegate(&mut parent, "parent", &call, seq);
        seq += 3;
        let mut child = Folder::for_session(&key, "".into());
        child.apply([event(
            1,
            "session",
            &json!({"id": key.id, "cwd": "/work", "parent": {"session": "parent", "call": call}}),
        )]);
        children.push((key, child));
    }
    let closed = parent.snapshot(Duration::ZERO);
    for row in &closed.rows {
        if matches!(&*row.body, RowBody::Child(_)) {
            parent.inline_child(row.id, true);
        }
    }
    assert_eq!(parent.take_actions().len(), count);
    for (key, child) in &mut children {
        parent.child_snapshot(key, &Arc::new(child.snapshot(Duration::ZERO)));
    }
    let open = parent.snapshot(Duration::ZERO);
    (parent, children, open)
}
