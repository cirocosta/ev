//! A shell call that waits for the reader's approval has not started, so
//! its row says that, not that a report is awaited.

use std::sync::Arc;
use std::time::Duration;

use ev_live::row::ProcessStatus;
use ev_live::{Folder, RowBody, SessionSnap, Signal};
use serde_json::{Value, json};

struct Journal {
    folder: Folder,
    seq: u64,
}

impl Journal {
    fn new() -> Self {
        let mut journal = Self {
            folder: Folder::new(Arc::from("s")),
            seq: 0,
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
        self.seq += 1;
        let mut event = json!({"seq": self.seq, "time": format!("2026-11-01T12:00:{:02}Z", self.seq % 60), "type": kind});
        event[kind.replace('.', "_")] = payload;
        self.folder.apply(vec![Signal::Event(Box::new(
            serde_json::from_value(event).expect("event"),
        ))]);
    }

    fn snap(&mut self) -> SessionSnap {
        self.folder.snapshot(Duration::ZERO)
    }
}

fn process_of_the_call(snap: &SessionSnap) -> Option<ProcessStatus> {
    snap.rows.iter().find_map(|row| match &*row.body {
        RowBody::Tool(line) => line.process,
        _ => None,
    })
}

#[test]
fn a_call_waiting_for_approval_says_so_until_it_is_decided() {
    let mut journal = Journal::new();
    // the call is shown before its approval arrives, as it streams
    assert_eq!(
        process_of_the_call(&journal.snap()),
        Some(ProcessStatus::Awaiting)
    );
    journal.push(
        "approval",
        json!({"id": "a1", "call_id": "c1", "tool": "shell", "effect": "run make"}),
    );
    let snap = journal.snap();
    let status = process_of_the_call(&snap);
    assert_eq!(status, Some(ProcessStatus::AwaitingApproval));
    assert_eq!(status.unwrap().label(), "Waiting for your approval");

    journal.push("decision", json!({"approval": "a1", "approved": true}));
    let snap = journal.snap();
    assert_eq!(
        process_of_the_call(&snap),
        Some(ProcessStatus::Awaiting),
        "once decided, the server's word stands"
    );
}
