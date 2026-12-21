//! incomplete/relayed origin metadata must not borrow another turn's label.

use super::*;
use ev_protocol::{Entry, Event};
use serde_json::json;

#[test]
fn missing_or_wrong_named_origin_keeps_raw_label_even_with_an_equal_prior_call_id() {
    let mut transcript = Transcript::default();
    for (seq, kind, body) in [
        (1, "session", json!({"id":"s"})),
        (2, "turn.start", json!({"id":"old"})),
        (
            3,
            "message",
            json!({"role":"assistant","tool_calls":[{"id":"call","name":"mcp_select_tool","arguments":{"tool":"old","server":"warehouse"}}]}),
        ),
        (
            4,
            "message",
            json!({"role":"tool","tool_call_id":"call","text":"done"}),
        ),
        (5, "turn.end", json!({"id":"old","status":"done"})),
        (6, "turn.start", json!({"id":"current"})),
        (
            7,
            "message",
            json!({"role":"assistant","tool_calls":[{"id":"call","name":"mcp_select_tool","arguments":{"tool":"new","server":"warehouse"}}]}),
        ),
        (
            8,
            "approval",
            json!({"id":"a","call_id":"call","tool":"mcp_select_tool","effect":"read remote records"}),
        ),
    ] {
        let mut value = json!({"seq":seq,"time":"2026-10-18T10:00:00Z","type":kind});
        value[kind.replace('.', "_")] = body;
        let event: Event = serde_json::from_value(value).expect("event");
        transcript.push(&event);
    }
    let (entry, original) = transcript
        .entries
        .iter()
        .enumerate()
        .rev()
        .find_map(|(at, e)| {
            if let Entry::Turn(t) = e {
                Some((at, t))
            } else {
                None
            }
        })
        .expect("current turn");
    for (missing, relayed) in [(true, false), (true, true), (false, false)] {
        let mut turn = original.clone();
        if missing {
            turn.items.retain(|i| !matches!(i, Item::Tool(_)));
        } else {
            let tool = turn
                .items
                .iter_mut()
                .find_map(|i| if let Item::Tool(t) = i { Some(t) } else { None })
                .expect("tool");
            tool.call.name = "shell".into();
        }
        let at = turn
            .items
            .iter()
            .position(|i| matches!(i, Item::Approval { .. }))
            .expect("approval");
        if relayed {
            let Item::Approval { approval, .. } = &mut turn.items[at] else {
                panic!("approval")
            };
            approval.delegation = "child-session".into();
        }
        let cx = Cx {
            transcript: &transcript,
            entry,
            turn: &turn,
            key: 1,
            cwd: "/w",
            machine: "",
        };
        let mut pieces = Vec::new();
        build(
            &cx,
            &mut process::Previews::default(),
            at,
            None,
            None,
            None,
            &mut pieces,
        );
        let RowBody::Approval(a) = &pieces[0].body else {
            panic!("approval row")
        };
        assert_eq!(&*a.tool, "mcp_select_tool");
        if missing {
            assert!(a.call.is_none() && a.subject.is_empty());
        }
    }
}
