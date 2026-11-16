//! approval display labels follow the originating MCP call without changing protocol targets.

use std::sync::Arc;
use std::time::Duration;

use ev_live::row::Decision;
use ev_live::{Folder, Row, RowBody, SessionSnap, Signal};
use serde_json::{Value, json};

fn event(seq: u64, kind: &str, body: Value) -> Signal {
    let mut value = json!({"seq":seq,"time":"2026-10-18T10:00:00Z","type":kind});
    value[kind.replace('.', "_")] = body;
    Signal::Event(Box::new(serde_json::from_value(value).expect("event")))
}

fn opening(name: &str, args: &Value, matching: bool) -> Vec<Signal> {
    vec![
        event(1, "session", json!({"id":"s"})),
        event(2, "turn.start", json!({"id":"old"})),
        event(
            3,
            "message",
            json!({"role":"assistant","tool_calls":[{"id":"call","name":name,"arguments":args}]}),
        ),
        event(
            4,
            "approval",
            json!({"id":"old-a","call_id":"call","tool":name,"effect":"old effect"}),
        ),
        event(5, "decision", json!({"approval":"old-a","approved":true})),
        event(
            6,
            "message",
            json!({"role":"tool","tool_call_id":"call","text":"done"}),
        ),
        event(7, "turn.end", json!({"id":"old","status":"done"})),
        event(8, "turn.start", json!({"id":"current"})),
        event(
            9,
            "message",
            json!({"role":"user","text":"current request"}),
        ),
        event(
            10,
            "message",
            json!({"role":"assistant","tool_calls":[{"id":"call","name":if matching { name } else { "shell" },"arguments":args}]}),
        ),
        event(
            11,
            "approval",
            json!({"id":"a","call_id":"call","tool":name,"effect":"current effect"}),
        ),
    ]
}

fn approval(snap: &SessionSnap, id: ev_live::RowId) -> &Row {
    snap.rows.iter().find(|r| r.id == id).expect("approval row")
}

fn label(row: &Row) -> &str {
    let RowBody::Approval(a) = &*row.body else {
        panic!("approval")
    };
    &a.tool
}

#[test]
fn mcp_labels_survive_full_append_decision_and_reset_derivation() {
    for (name, args, expected) in [
        ("mcp__warehouse__lookup", json!({}), "lookup on warehouse"),
        (
            "mcp_select_tool",
            json!({"tool":"lookup","server":"warehouse"}),
            "lookup on warehouse",
        ),
        (
            "mcp_search",
            json!({"query":"find records"}),
            "find records",
        ),
    ] {
        let events = opening(name, &args, true);
        let mut full = Folder::new(Arc::from("s"));
        full.apply(events.clone());
        let whole = full.snapshot(Duration::ZERO);
        let mut incremental = Folder::new(Arc::from("s"));
        for signal in &events {
            incremental.apply([signal.clone()]);
        }
        let snap = incremental.snapshot(Duration::ZERO);
        let id = snap.approval_row.expect("pending target");
        assert_eq!(label(approval(&snap, id)), expected);
        assert_eq!(label(approval(&whole, id)), expected);
        assert_eq!(snap.approval.as_ref().expect("protocol").tool, name);
        let old = approval(&snap, id);
        incremental.apply([event(12, "voice", json!({"action":"start","by":"reader"}))]);
        let unrelated = incremental.snapshot(Duration::ZERO);
        assert_eq!(approval(&unrelated, id).rev, old.rev);
        assert!(Arc::ptr_eq(&approval(&unrelated, id).body, &old.body));
        incremental.apply([event(
            13,
            "decision",
            json!({"approval":"a","approved":false,"reason":"reviewed"}),
        )]);
        let decided = incremental.snapshot(Duration::ZERO);
        assert!(decided.approval.is_none());
        let row = approval(&decided, id);
        assert!(row.rev > old.rev);
        assert_eq!(label(row), expected);
        assert!(matches!(&*row.body, RowBody::Approval(a) if a.decision == Decision::Denied));
        incremental.apply([Signal::Reset]);
        incremental.apply(events);
        let replayed = incremental.snapshot(Duration::ZERO);
        assert_eq!(replayed.approval_row, Some(id));
        assert_eq!(label(approval(&replayed, id)), expected);
        assert!(approval(&replayed, id).rev > row.rev);
    }
}

#[test]
fn selection_and_search_labels_sanitize_unicode_controls_and_keep_pinned_limits() {
    let dirty = format!("{}\n\u{202e}suffix", "界é".repeat(60));
    let expected = "界é".repeat(48);
    for (name, args, suffix) in [
        ("mcp_search", json!({"query":dirty}), ""),
        (
            "mcp_select_tool",
            json!({"tool":dirty,"server":"storage\n\u{202e}east"}),
            " on storage  east",
        ),
    ] {
        let mut folder = Folder::new(Arc::from("s"));
        folder.apply(opening(name, &args, true));
        let snap = folder.snapshot(Duration::ZERO);
        assert_eq!(
            label(approval(&snap, snap.approval_row.expect("target"))),
            format!("{expected}{suffix}")
        );
    }
}
