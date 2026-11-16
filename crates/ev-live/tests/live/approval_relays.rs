//! a child's approval cannot borrow a colliding completed parent call's display label.

use std::sync::Arc;
use std::time::Duration;

use ev_live::{Folder, RowBody, Signal};
use ev_protocol::Event;
use serde_json::json;

fn journal() -> Vec<Event> {
    [
        (1, "session", json!({"id":"parent"})),
        (2, "turn.start", json!({"id":"t"})),
        (3, "message", json!({"role":"user","text":"inspect records"})),
        (4, "message", json!({"role":"assistant","tool_calls":[{"id":"X","name":"mcp_select_tool","arguments":{"tool":"lookup","server":"warehouse"}}]})),
        (5, "message", json!({"role":"tool","tool_call_id":"X","text":"selected"})),
        (6, "turn.end", json!({"id":"t","status":"done"})),
        (7, "approval", json!({"id":"child-approval","delegation":"child","call_id":"X","tool":"mcp_select_tool","effect":"child selects a remote tool"})),
    ].into_iter().map(|(seq, kind, body)| {
        let mut value = json!({"seq":seq,"time":"2026-10-18T10:00:00Z","type":kind});
        value[kind.replace('.', "_")] = body;
        serde_json::from_value(value).expect("event")
    }).collect()
}

#[test]
fn relayed_pending_and_decided_labels_ignore_a_same_id_same_name_completed_parent_call() {
    for incremental in [false, true] {
        let events = journal();
        let mut authority = ev_protocol::State::default();
        for event in &events {
            authority.apply(event).expect("valid relay admission");
        }
        assert!(authority.turn.is_none());
        assert_eq!(
            authority.approval.as_ref().expect("relay").delegation,
            "child"
        );
        let mut folder = Folder::new(Arc::from("parent"));
        if incremental {
            for event in events {
                folder.apply([Signal::Event(Box::new(event))]);
            }
        } else {
            folder.apply(events.into_iter().map(|e| Signal::Event(Box::new(e))));
        }
        let pending = folder.snapshot(Duration::ZERO);
        let target = pending.approval_row.expect("exact relay row");
        assert_eq!(pending.approval.as_deref(), authority.approval.as_ref());
        let row = pending
            .rows
            .iter()
            .find(|r| r.id == target)
            .expect("pending row");
        let RowBody::Approval(approval) = &*row.body else {
            panic!("approval")
        };
        let pending_label = Arc::clone(&approval.tool);
        // keep the existing subject/call metadata scope separate from this label fix.
        assert_eq!(&*approval.subject, "MCP call");
        assert!(approval.call.is_some());
        let decision: Event = serde_json::from_value(json!({"seq":8,"time":"2026-10-18T10:00:01Z","type":"decision","decision":{"approval":"child-approval","approved":true}})).expect("decision");
        authority.apply(&decision).expect("valid relay decision");
        folder.apply([Signal::Event(Box::new(decision))]);
        let decided = folder.snapshot(Duration::ZERO);
        assert!(decided.approval.is_none());
        let next = decided
            .rows
            .iter()
            .find(|r| r.id == target)
            .expect("decided row");
        assert!(next.rev > row.rev);
        let RowBody::Approval(approval) = &*next.body else {
            panic!("approval")
        };
        assert_eq!(
            (&*pending_label, &*approval.tool),
            ("mcp_select_tool", "mcp_select_tool")
        );
        assert_eq!(&*approval.subject, "MCP call");
        assert!(approval.call.is_some());
    }
}
