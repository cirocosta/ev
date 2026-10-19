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
    assert_eq!(transcript.state.messages.len(), 1);
    assert!(
        transcript.state.messages[0]
            .text
            .contains("Read the file before editing it again")
    );
    assert_eq!(transcript.state.messages[0].input, "");
    assert_eq!(transcript.state.messages[0].tool_calls.len(), 0);
    assert!(transcript.state.turn.is_none());
    assert_eq!(transcript.turns().count(), 0);
}

#[test]
fn file_edit_validation_matches_server_facts() {
    for path in ["relative", "/w/../a", "/w/./a", "/w//a", "/w/a/"] {
        let mut log = events();
        log[1].file_edit.as_mut().unwrap().edit.path = path.into();
        assert!(
            Transcript::from_events(&log).state.messages.is_empty(),
            "{path}"
        );
    }
    for hash in ["a".repeat(64), "A".repeat(16), "g".repeat(16)] {
        let mut log = events();
        log[1].file_edit.as_mut().unwrap().edit.before_hash = hash;
        assert_eq!(Transcript::from_events(&log).state.messages.len(), 0);
    }
    let mut log = events();
    let edit = &mut log[1].file_edit.as_mut().unwrap().edit;
    edit.before = "hello".into();
    edit.before_hash = "2cf24dba5fb0a30e".into();
    assert_eq!(Transcript::from_events(&log).state.messages.len(), 1);
    log[1].file_edit.as_mut().unwrap().edit.before.push('!');
    assert_eq!(Transcript::from_events(&log).state.messages.len(), 0);
    log[1].file_edit.as_mut().unwrap().edit.before = "a".repeat((256 << 10) + 1);
    assert_eq!(Transcript::from_events(&log).state.messages.len(), 0);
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
    assert_eq!(transcript.state.messages.len(), 0);
}
