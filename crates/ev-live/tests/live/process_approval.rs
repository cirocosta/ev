//! A shell call that waits for the reader's approval has not started, so
//! its row says that, not that a report is awaited.

use std::sync::Arc;
use std::time::Duration;

use ev_live::row::{ProcessStatus, RowId, ToolState};
use ev_live::{Folder, RowBody, SessionSnap, Signal};
use serde_json::{Value, json};

struct Journal {
    folder: Folder,
    events: Vec<Signal>,
}

impl Journal {
    fn new() -> Self {
        let mut journal = Self {
            folder: Folder::new(Arc::from("s")),
            events: Vec::new(),
        };
        journal.push("session", json!({"id": "s", "cwd": "/work"}));
        journal.push("turn.start", json!({"id": "t1"}));
        journal.push(
            "message",
            json!({"role": "user", "text": "go", "input": ""}),
        );
        journal.push(
            "message",
            json!({"role": "assistant", "tool_calls": [{"id": "c1", "name": "shell",
                "arguments": {"action": "run", "command": "make"}}]}),
        );
        journal
    }

    fn push(&mut self, kind: &str, payload: Value) {
        let seq = self.events.len() + 1;
        let mut event =
            json!({"seq": seq, "time": format!("2026-11-01T12:00:{:02}Z", seq % 60), "type": kind});
        event[kind.replace('.', "_")] = payload;
        let event = Signal::Event(Box::new(serde_json::from_value(event).expect("event")));
        self.events.push(event.clone());
        self.folder.apply([event]);
    }

    fn snap(&mut self) -> SessionSnap {
        let live = self.folder.snapshot(Duration::ZERO);
        let mut replay = Folder::new(Arc::from("s"));
        replay.apply(self.events.clone());
        let cold = replay.snapshot(Duration::ZERO);
        assert_eq!(process(&live), process(&cold));
        assert_eq!(live.open_turn, cold.open_turn);
        assert_eq!(live.approval, cold.approval);
        live
    }
}

fn process(snap: &SessionSnap) -> (RowId, ProcessStatus, ToolState) {
    snap.rows
        .iter()
        .find_map(|row| match &*row.body {
            RowBody::Tool(line) => line.process.map(|status| (row.id, status, line.state)),
            _ => None,
        })
        .expect("shell process row")
}

fn waiting_for_approval() -> (Journal, RowId) {
    let mut journal = Journal::new();
    let (id, status, _) = process(&journal.snap());
    assert_eq!(status, ProcessStatus::Awaiting);
    journal.push(
        "approval",
        json!({"id": "a1", "call_id": "c1", "tool": "shell", "effect": "run make"}),
    );
    let snap = journal.snap();
    assert!(snap.approval.is_some());
    assert_eq!(snap.open_turn.as_deref(), Some("t1"));
    let waiting = process(&snap);
    assert_eq!(
        waiting,
        (id, ProcessStatus::AwaitingApproval, ToolState::Running)
    );
    assert_eq!(waiting.1.label(), "Waiting for your approval");
    (journal, id)
}

#[test]
fn a_call_waiting_for_approval_says_so_until_it_is_decided() {
    let (mut journal, id) = waiting_for_approval();
    journal.push("decision", json!({"approval": "a1", "approved": true}));
    let snap = journal.snap();
    assert!(snap.approval.is_none());
    assert_eq!(snap.open_turn.as_deref(), Some("t1"));
    assert_eq!(
        process(&snap),
        (id, ProcessStatus::Awaiting, ToolState::Running)
    );
}

#[test]
fn an_interrupted_turn_retains_its_undecided_approval_on_replay() {
    let (mut journal, id) = waiting_for_approval();
    journal.push("turn.end", json!({"id":"t1", "status":"interrupted"}));
    let snap = journal.snap();
    assert!(snap.approval.is_none());
    assert!(snap.open_turn.is_none());
    assert_eq!(
        process(&snap),
        (id, ProcessStatus::AwaitingApproval, ToolState::Running)
    );
}
