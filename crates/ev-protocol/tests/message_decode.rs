use ev_protocol::{authority::AuthoritativeState, model};
use serde_json::{Value, json};

fn apply(state: &mut AuthoritativeState, kind: &str, payload: Value) {
    let mut event = json!({"seq":state.last_seq+1,"time":"2026-10-23T12:00:00Z","type":kind});
    event[kind.replace('.', "_")] = payload;
    state.apply(&event).unwrap();
}

#[test]
fn message_replay_retains_owned_model_and_original_evidence() {
    let mut state = AuthoritativeState::default();
    apply(&mut state, "session", json!({"id":"s","cwd":"/tmp"}));
    apply(&mut state, "turn.start", json!({"id":"t"}));
    let numbers: Value = serde_json::from_str(
        r#"{"zero":-0,"float_zero":-0.0,"big":1234567890123456789012345678901234567890123456789,"huge":1e400,"tiny":1e-1000}"#,
    ).unwrap();
    for message in [
        json!({"role":"assistant","attachments":null,
            "replay":null,"marks":null,"memory":null,"mcp_calls":null}),
        json!({"role":"assistant","text":"verified 🦀","phase":"commentary",
            "replay":{"provider":"fixture","model":"fixture","items":[numbers]},
            "attachments":[{"ref":"attachment-id","name":"example.png","mime":"image/png",
                "size":1024,"width":32,"height":24}],
            "future":{"opaque":[1,2,3]},"marks":[],"memory":{},"mcp_calls":{}}),
        json!({"role":"assistant","tool_calls":[{"id":"call","name":"shell",
            "arguments":{"command":"printf hello","numbers":numbers}}]}),
    ] {
        let expected: model::Message = serde_json::from_value(message.clone()).unwrap();
        apply(&mut state, "message", message.clone());
        assert_eq!(state.messages().last(), Some(&expected));
        assert_eq!(state.message_records.last().unwrap(), &message);
    }
}

#[test]
fn shared_events_are_retained_without_a_copy() {
    let mut state = AuthoritativeState::default();
    apply(&mut state, "session", json!({"id":"s","cwd":"/tmp"}));
    apply(&mut state, "turn.start", json!({"id":"t"}));
    let event = std::sync::Arc::new(json!({"seq":3,"time":"2026-10-23T12:00:00Z",
        "type":"message","message":{"role":"user","text":"journaled"}}));
    state.apply_shared(&event).unwrap();
    let record = state.message_records.last_mut().unwrap();
    assert!(std::ptr::eq(
        &raw const **record,
        &raw const event["message"]
    ));
    // a change to the retained record leaves the journaled event as written.
    record["text"] = json!("repaired");
    assert_eq!(state.message_records[0]["text"], "repaired");
    assert_eq!(event["message"]["text"], "journaled");
}

#[test]
fn strict_message_decode_preserves_error_order_and_text() {
    let mut state = AuthoritativeState::default();
    apply(&mut state, "session", json!({"id":"s","cwd":"/tmp"}));
    apply(&mut state, "turn.start", json!({"id":"t"}));
    let mut message = json!({"role":"assistant","replay":true,"marks":true,
        "memory":true,"mcp_calls":{"call":true}});
    for (field, expected) in [
        (
            "replay",
            "invalid model message: invalid type: boolean `true`, expected struct Replay",
        ),
        (
            "marks",
            "invalid message marks: invalid type: boolean `true`, expected a sequence",
        ),
        (
            "memory",
            "invalid message memory: invalid type: boolean `true`, expected struct Recall",
        ),
        (
            "mcp_calls",
            "invalid message MCP calls: invalid type: boolean `true`, expected struct MCPCall",
        ),
    ] {
        let event = json!({"seq":state.last_seq+1,"time":"2026-10-23T12:00:00Z",
            "type":"message","message":message});
        let before = state.clone();
        assert_eq!(state.prepare(&event).unwrap_err().message, expected);
        assert_eq!(state, before);
        message.as_object_mut().unwrap().remove(field);
    }
}

#[test]
fn malformed_message_evidence_is_rejected_without_mutation() {
    let mut state = AuthoritativeState::default();
    apply(&mut state, "session", json!({"id":"s","cwd":"/tmp"}));
    apply(&mut state, "turn.start", json!({"id":"t"}));
    for (field, invalid, error) in [
        ("replay", json!(true), "invalid model message"),
        ("marks", json!(true), "invalid message marks"),
        ("memory", json!(true), "invalid message memory"),
        (
            "mcp_calls",
            json!({"call":true}),
            "invalid message MCP calls",
        ),
    ] {
        let mut message = json!({"role":"assistant","text":"verified"});
        message[field] = invalid;
        let event = json!({"seq":state.last_seq+1,"time":"2026-10-23T12:00:00Z",
            "type":"message","message":message});
        let before = state.clone();
        let rejected = state.apply(&event).unwrap_err();
        assert!(rejected.message.starts_with(error), "{rejected}");
        assert_eq!(state, before);
    }
}
