use ev_protocol::{AuthoritativeState, Entry, Event, Item, Note, State, Transcript};
use serde_json::{Value, json};

fn raw(seq: u64, kind: &str, payload: Value) -> Value {
    let mut event = json!({"seq":seq,"time":"2026-11-01T12:00:00Z","type":kind});
    event[kind.replace('.', "_")] = payload;
    event
}

fn history() -> Vec<Value> {
    vec![
        raw(1, "session", json!({"id":"a".repeat(32),"cwd":"/tmp"})),
        raw(2, "turn.start", json!({"id":"first"})),
        raw(
            3,
            "message",
            json!({"role":"user","text":"original question"}),
        ),
        raw(
            4,
            "message",
            json!({"role":"assistant","text":"original answer"}),
        ),
        raw(5, "turn.end", json!({"id":"first","status":"done"})),
        raw(6, "turn.start", json!({"id":"second"})),
        raw(7, "message", json!({"role":"user","text":"continue here"})),
    ]
}

#[test]
fn fork_receipt_is_passive_and_keeps_existing_item_identities() {
    let mut authority = AuthoritativeState::default();
    let mut transcript = Transcript::default();
    for event in history() {
        authority.apply(&event).unwrap();
        transcript.push(&serde_json::from_value(event).unwrap());
    }
    let before = transcript.entries.clone();
    let messages = authority.messages();
    let updated = authority.updated;
    let mut receipt = raw(
        8,
        "fork.created",
        json!({"session":"b".repeat(32),"seq":3,"title":"Fork of Original"}),
    );
    receipt["time"] = json!("2026-11-01T12:01:00Z");
    authority.apply(&receipt).unwrap();
    transcript.push(&serde_json::from_value(receipt).unwrap());
    assert_eq!(authority.messages(), messages);
    assert_eq!(authority.updated, updated);
    assert_eq!(authority.turn.as_deref(), Some("second"));
    assert_eq!(transcript.entries.len(), before.len());
    let (Entry::Turn(old), Entry::Turn(current)) = (&before[0], &transcript.entries[0]) else {
        panic!("turns")
    };
    assert_eq!(&current.items[..old.items.len()], old.items);
    assert!(matches!(
        current.items.last(),
        Some(Item::Note(Note::ForkCreated {
            anchor: Some(0),
            ..
        }))
    ));
    assert_eq!(transcript.entries[1], before[1]);
    assert_eq!(transcript.source(3), Some((0, 0)));
    assert_eq!(transcript.source(7), Some((1, 0)));
}

#[test]
fn fork_receipts_reject_duplicates_and_invalid_identity() {
    let mut state = State::default();
    for event in history() {
        state
            .apply(&serde_json::from_value(event).unwrap())
            .unwrap();
    }
    for payload in [
        json!({"session":"bad","seq":3,"title":"Fork"}),
        json!({"session":"a".repeat(32),"seq":3,"title":"Fork"}),
        json!({"session":"b".repeat(32),"seq":0,"title":"Fork"}),
        json!({"session":"b".repeat(32),"seq":1,"title":"Fork"}),
        json!({"session":"b".repeat(32),"seq":2,"title":"Fork"}),
        json!({"session":"b".repeat(32),"seq":8,"title":"Fork"}),
        json!({"session":"b".repeat(32),"seq":3,"title":""}),
        json!({"session":"b".repeat(32),"seq":3,"title":"x".repeat(201)}),
    ] {
        let event: Event = serde_json::from_value(raw(8, "fork.created", payload)).unwrap();
        assert!(state.validate_event(&event).is_err());
    }
    let payload = json!({"session":"b".repeat(32),"seq":3,"title":"Fork"});
    state
        .apply(&serde_json::from_value(raw(8, "fork.created", payload.clone())).unwrap())
        .unwrap();
    assert!(
        state
            .apply(&serde_json::from_value(raw(9, "fork.created", payload)).unwrap())
            .is_err()
    );
}

#[test]
fn fork_origin_is_one_idle_boundary_matching_the_header() {
    let mut state = State::default();
    state.apply(&serde_json::from_value(raw(1, "session", json!({"id":"b".repeat(32),"cwd":"/tmp","fork":{"session":"a".repeat(32),"seq":123}}))).unwrap()).unwrap();
    let origin = json!({"session":"a".repeat(32),"seq":123,"title":"Original","fork_title":"Fork of Original"});
    let mut wrong = origin.clone();
    wrong["seq"] = json!(124);
    assert!(
        state
            .validate_event(&serde_json::from_value(raw(2, "fork.origin", wrong)).unwrap())
            .is_err()
    );
    state
        .apply(&serde_json::from_value(raw(2, "fork.origin", origin.clone())).unwrap())
        .unwrap();
    assert!(
        state
            .apply(&serde_json::from_value(raw(3, "fork.origin", origin)).unwrap())
            .is_err()
    );
    assert_eq!(state.messages, 0);
    assert!(state.turn.is_none());
}
