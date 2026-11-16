//! paused MCP approval states and a consistent retained-prepare replacement.

use super::{Rig, approval_waits::Harness, rest::assert_rests, screen};
use ev_desk::staged_feed::{ID, Journal};
use ev_live::{Folder, RowBody, SessionKey, Signal};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

pub const EFFECT: &str = "inspect the remote records";

pub fn pending(name: &str, args: &Value) -> Harness {
    let mut h = Harness::new(false, false);
    h.publish("decision", json!({"approval":"a","approved":true}));
    h.publish("message", call(name, args));
    let seq = h.publish("approval", approval(name));
    h.journal_consumed(seq);
    h.rig.resize(640.0, 800.0);
    let row = target(&mut h);
    screen::reveal(&mut h.rig, row);
    prepared(&mut h);
    h
}

pub fn target(h: &mut Harness) -> u64 {
    h.rig
        .desk()
        .feed()
        .expect("feed")
        .snapshot()
        .approval_row
        .expect("MCP approval")
        .0
}

pub fn prepared(h: &mut Harness) {
    h.notifications
        .until(&mut h.rig, "MCP approval prepared", |desk| {
            desk.feed().is_some_and(|f| {
                f.view()
                    .layout()
                    .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
            })
        });
}

fn call(name: &str, args: &Value) -> Value {
    json!({"role":"assistant","tool_calls":[{"id":"mcp-call","name":name,"arguments":args}]})
}

fn approval(name: &str) -> Value {
    json!({"id":"mcp","call_id":"mcp-call","tool":name,"effect":EFFECT})
}

pub fn steady(decided: bool) -> Rig {
    let mut h = pending(
        "mcp_select_tool",
        &json!({"tool":"long remote lookup ".repeat(9),"server":"storage"}),
    );
    let row = target(&mut h);
    if decided {
        let seq = h.publish("decision", json!({"approval":"mcp","approved":true}));
        h.journal_consumed(seq);
    }
    screen::reveal(&mut h.rig, row);
    prepared(&mut h);
    assert_rests(&mut h.rig, "long MCP approval");
    h.rig
}

/// full derivation uses the same journal shape as pending, then preserves
/// the producer's revision contract when publishing through its real Slot.
pub fn replace(h: &mut Harness, name: &str, args: &Value) {
    let slot = h.slot();
    let before = slot.load();
    let mut journal = Journal::new(json!({"id":ID,"settings":{"model":"m","permissions":"ask"}}));
    journal.push(0, "turn.start", json!({"id":"t"}));
    journal.push(0, "message", json!({"role":"user","text":"check"}));
    journal.push(0, "message", json!({"role":"assistant","tool_calls":[{"id":"call","name":"shell","arguments":{"command":"make test"}}]}));
    journal.push(
        0,
        "approval",
        json!({"id":"a","call_id":"call","tool":"shell","effect":"run make test"}),
    );
    journal.push(1, "decision", json!({"approval":"a","approved":true}));
    journal.push(1, "message", call(name, args));
    journal.push(1, "approval", approval(name));
    let key = SessionKey::new("alpha", ID);
    let mut folder = Folder::for_session(&key, "".into());
    folder.apply(
        std::iter::once(Signal::Connected).chain(
            journal
                .text()
                .lines()
                .map(|l| Signal::Event(Box::new(serde_json::from_str(l).expect("event")))),
        ),
    );
    let mut next = folder.snapshot(Duration::ZERO);
    assert_eq!(next.approval_row, before.approval_row);
    // only the originating display metadata changes; protocol equality
    // cannot reject the unseen label, so the presented revision must.
    assert_eq!(next.approval, before.approval);
    assert_eq!(next.rows.len(), before.rows.len());
    next.rows = next
        .rows
        .iter()
        .zip(before.rows.iter())
        .map(|(new, old)| {
            assert_eq!(new.id, old.id);
            if new.body == old.body && new.depth == old.depth && new.fold == old.fold {
                old.clone()
            } else {
                let mut changed = new.clone();
                changed.rev = old.rev + 1;
                changed
            }
        })
        .collect();
    let id = next.approval_row.expect("pending row");
    let row = next.rows.iter().find(|r| r.id == id).expect("row");
    let old = before.rows.iter().find(|r| r.id == id).expect("old row");
    assert_ne!(row.rev, old.rev);
    assert!(
        matches!((&*old.body, &*row.body), (RowBody::Approval(a), RowBody::Approval(b)) if a.tool != b.tool)
    );
    next.generation = before.generation + 1;
    next.reset_epoch = before.reset_epoch;
    next.seq = before.seq;
    slot.publish(Arc::new(next));
}
