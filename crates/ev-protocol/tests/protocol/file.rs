use ev_protocol::{Entry, Event, Note, Transcript};

fn events() -> Vec<Event> {
    let mut values = [
        serde_json::json!({"type":"session","session":{"id":"s","cwd":"/w"}}),
        serde_json::json!({"type":"file.edit","file_edit":{"client":"human","edit":{"path":"/w/a.rs","added":2,"removed":1,"before_hash":"a".repeat(16),"after_hash":"b".repeat(16)}}}),
    ];
    values
        .iter_mut()
        .enumerate()
        .map(|(i, value)| {
            value["seq"] = (i + 1).into();
            value["time"] = "2026-10-19T10:00:00Z".into();
            serde_json::from_value(value.clone()).unwrap()
        })
        .collect()
}

#[test]
fn human_first_edit_replays_as_a_note_and_context_not_an_input_or_tool() {
    let transcript = Transcript::from_events(&events());
    assert!(
        matches!(&transcript.entries[..], [Entry::Note(Note::FileEdit { edit, .. })] if edit.client == "human")
    );
    // the fold counts the server's context message for the model.
    assert_eq!(transcript.state.messages, 1);
    assert!(transcript.state.turn.is_none());
    assert_eq!(transcript.turns().count(), 0);
}

#[test]
fn file_edit_validation_matches_server_facts() {
    for path in ["relative", "/w/../a", "/w/./a", "/w//a", "/w/a/"] {
        let mut log = events();
        log[1].file_edit.as_mut().unwrap().edit.path = path.into();
        assert!(Transcript::from_events(&log).state.messages == 0, "{path}");
    }
    for hash in ["a".repeat(64), "A".repeat(16), "g".repeat(16)] {
        let mut log = events();
        log[1].file_edit.as_mut().unwrap().edit.before_hash = hash;
        assert_eq!(Transcript::from_events(&log).state.messages, 0);
    }
    let mut log = events();
    let edit = &mut log[1].file_edit.as_mut().unwrap().edit;
    edit.before = "hello".into();
    edit.before_hash = "2cf24dba5fb0a30e".into();
    assert_eq!(Transcript::from_events(&log).state.messages, 1);
    log[1].file_edit.as_mut().unwrap().edit.before.push('!');
    assert_eq!(Transcript::from_events(&log).state.messages, 0);
    log[1].file_edit.as_mut().unwrap().edit.before = "a".repeat((256 << 10) + 1);
    assert_eq!(Transcript::from_events(&log).state.messages, 0);
}

#[test]
fn human_edit_is_admitted_during_an_active_turn() {
    let mut log = events();
    let turn: Event = serde_json::from_value(serde_json::json!({
        "type":"turn.start", "seq":2, "time":"2026-10-19T10:00:00Z",
        "turn_start":{"id":"active"}
    }))
    .unwrap();
    log[1].seq = 3;
    log.insert(1, turn);
    let transcript = Transcript::from_events(&log);
    assert_eq!(transcript.state.turn.as_deref(), Some("active"));
    assert_eq!(transcript.state.messages, 1);
    assert!(
        transcript
            .entries
            .iter()
            .any(|entry| matches!(entry, Entry::Turn(turn) if turn.items.iter().any(|item| matches!(item, ev_protocol::Item::Note(Note::FileEdit { .. })))))
    );
}

#[test]
fn missing_client_is_a_fold_error_not_a_save() {
    let mut events = events();
    events[1].file_edit.as_mut().unwrap().client.clear();
    let transcript = Transcript::from_events(&events);
    assert!(matches!(
        &transcript.entries[..],
        [Entry::Note(Note::Error(_))]
    ));
    assert_eq!(transcript.state.messages, 0);
}
