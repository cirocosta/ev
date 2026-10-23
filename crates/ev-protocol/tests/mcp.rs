use ev_protocol::{Event, Item, Transcript};
use serde_json::{Value, json};

fn replay(metadata: &Value) -> Transcript {
    let values = [
        json!({"type":"session","session":{"id":"mcp-display","cwd":"/synthetic","settings":{"model":"test","permissions":"ask"}}}),
        json!({"type":"turn.start","turn_start":{"id":"turn"}}),
        json!({"type":"message","message":{"role":"assistant","tool_calls":[
            {"id":"jira","name":"mcp__tickets__opaque","arguments":{"issueIdOrKey":"DEMO-42"}},
            {"id":"slack","name":"mcp__chat__opaque","arguments":{"query":"private-query"}},
            {"id":"local","name":"shell","arguments":{"command":"true"}}
        ],"mcp_calls":metadata}}),
    ];
    let events: Vec<Event> = values
        .into_iter()
        .enumerate()
        .map(|(index, mut value)| {
            value["seq"] = json!(index + 1);
            value["time"] = json!("2026-10-20T12:00:00Z");
            serde_json::from_value(value).unwrap()
        })
        .collect();
    Transcript::from_events(&events)
}

#[test]
fn pending_mcp_identity_is_historical_display_evidence() {
    let transcript = replay(&json!({
        "jira":{"server":"tickets","tool":"getJiraIssue"},
        "slack":{"server":"chat","tool":"search"}
    }));
    let turn = transcript.turns().next().unwrap();
    let Item::Tool(tool) = &turn.items[0] else {
        panic!("tool")
    };
    assert!(tool.result.is_none());
    let identity = tool
        .mcp
        .as_deref()
        .expect("identity before approval or result");
    assert_eq!(
        (identity.server.as_str(), identity.tool.as_str()),
        ("tickets", "getJiraIssue")
    );
    let Item::Tool(slack) = &turn.items[1] else {
        panic!("tool")
    };
    assert_eq!(slack.mcp.as_ref().unwrap().tool, "search");
}

#[test]
fn optional_display_metadata_does_not_break_replay() {
    for metadata in [
        Value::Null,
        json!(42),
        json!([]),
        json!({"jira":{"server":7}}),
    ] {
        let transcript = replay(&metadata);
        assert_eq!(transcript.turns().next().unwrap().items.len(), 3);
    }
}

#[test]
fn malformed_or_unmatched_identities_do_not_invent_calls() {
    let transcript = replay(&json!({
        "jira":{"server":"tickets","tool":"getJiraIssue"},
        "slack":{"server":"chat","tool":12},
        "local":{"server":"not-local","tool":"notShell"},
        "orphan":{"server":"other","tool":"hidden"}
    }));
    let turn = transcript.turns().next().unwrap();
    let calls: Vec<_> = turn
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Tool(tool) => Some(tool),
            _ => None,
        })
        .collect();
    assert_eq!(calls.len(), 3);
    assert!(calls[0].mcp.is_some());
    assert!(calls[1].mcp.is_none());
    assert!(calls[2].mcp.is_none());
}

#[test]
fn legacy_and_blank_identities_leave_calls_usable() {
    for metadata in [
        json!({}),
        json!({"jira":{"server":"  ","tool":"getJiraIssue"}}),
        json!({"jira":{"server":"tickets","tool":""}}),
    ] {
        let transcript = replay(&metadata);
        let turn = transcript.turns().next().unwrap();
        let Item::Tool(tool) = &turn.items[0] else {
            panic!("tool")
        };
        assert!(tool.mcp.is_none());
        assert_eq!(tool.call.name, "mcp__tickets__opaque");
        assert_eq!(tool.call.arguments["issueIdOrKey"], "DEMO-42");
    }
}

#[test]
fn recovery_result_does_not_replace_originating_identity() {
    let mut transcript = replay(&json!({"jira":{"server":"tickets","tool":"getJiraIssue"}}));
    let recovered: Event = serde_json::from_value(json!({"seq":4,"time":"2026-10-20T12:00:01Z","type":"message","message":{
        "role":"tool","tool_call_id":"jira","text":"outcome unknown","failed":true,"interrupted":true,
        "mcp_calls":{"jira":{"server":"wrong","tool":"notTheOperation"}}
    }})).unwrap();
    transcript.push(&recovered);
    let turn = transcript.turns().next().unwrap();
    let Item::Tool(tool) = &turn.items[0] else {
        panic!("tool")
    };
    assert_eq!(tool.mcp.as_ref().unwrap().tool, "getJiraIssue");
    assert!(tool.result.as_ref().unwrap().interrupted);
    assert_eq!(tool.result.as_ref().unwrap().text, "outcome unknown");
}
