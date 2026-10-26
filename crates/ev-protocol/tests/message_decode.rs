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
            "replay":null,"marks":null,"memory":null}),
        json!({"role":"assistant","text":"verified 🦀","phase":"commentary",
            "replay":{"provider":"fixture","model":"fixture","items":[numbers]},
            "attachments":[{"ref":"attachment-id","name":"example.png","mime":"image/png",
                "size":1024,"width":32,"height":24}],
            "future":{"opaque":[1,2,3]},"marks":[],"memory":{}}),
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
        &raw const *record.value(),
        &raw const event["message"]
    ));
    // a change to the retained record leaves the journaled event as written.
    record.make_mut()["text"] = json!("repaired");
    assert_eq!(state.message_records[0].value()["text"], "repaired");
    assert_eq!(event["message"]["text"], "journaled");
}

#[test]
fn line_records_decode_as_the_values_they_were_admitted_from() {
    let mut lines = AuthoritativeState::default();
    let mut values = AuthoritativeState::default();
    // a decoded value turns an integer -0 into 0 when it decodes a model
    // message; a line keeps the number as journaled.
    let numbers = r#"{"big":1234567890123456789012345678901234567890,"huge":1e400,"x":-1.50}"#;
    let events = [
        r#"{"seq":1,"time":"2026-10-23T12:00:00Z","type":"session","session":{"id":"s","cwd":"/tmp"}}"#
            .to_owned(),
        r#"{"seq":2,"time":"2026-10-23T12:00:00Z","type":"turn.start","turn_start":{"id":"t"}}"#
            .to_owned(),
        format!(
            r#"{{"type":"message","seq":3,"time":"2026-10-23T12:00:00Z","message":{{"role":"assistant","text":"a \"quoted\" 🦀","future":{numbers},"tool_calls":[{{"id":"c","name":"shell","arguments":{numbers}}}]}}}}"#
        ),
        // a repeated key keeps its last value, as the decoded event did.
        r#"{"seq":4,"time":"2026-10-23T12:00:00Z","type":"message","message":{"role":"user","text":"first"},"message":{"role":"tool","tool_call_id":"c","text":"last"}}"#
            .to_owned(),
    ];
    for event in &events {
        let line = bytes::Bytes::from(format!("{event}\n"));
        let raw: Value = serde_json::from_slice(&line).unwrap();
        lines.apply_line(&raw, &line).unwrap();
        values.apply(&raw).unwrap();
    }
    assert_eq!(lines.message_records.len(), 2);
    assert_eq!(lines.message_records, values.message_records);
    assert_eq!(lines.messages(), values.messages());
    assert_eq!(lines.message_records[1].value()["text"], "last");
    assert_eq!(lines.open_calls(), values.open_calls());
    // a change copies the record and leaves the line as journaled.
    lines.message_records[0].make_mut()["text"] = json!("changed");
    assert_eq!(lines.message_records[0].value()["text"], "changed");
    assert_eq!(lines.message_records[0].message().text, "changed");
}

#[test]
fn strict_message_decode_preserves_error_order_and_text() {
    let mut state = AuthoritativeState::default();
    apply(&mut state, "session", json!({"id":"s","cwd":"/tmp"}));
    apply(&mut state, "turn.start", json!({"id":"t"}));
    let mut message = json!({"role":"assistant","replay":true,"marks":true,
        "memory":true});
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
