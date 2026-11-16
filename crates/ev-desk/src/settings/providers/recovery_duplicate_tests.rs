//! an unsaved duplicate ID must never redirect the editor's typed key.

use super::*;

fn loaded() -> Providers {
    let mut state = Providers {
        machine: Some("alpha".into()),
        ..Providers::default()
    };
    let reply = serde_json::from_value(serde_json::json!({
        "config":{"connections":[
            {"id":"a","name":"Saved A","adapter":"chat"},
            {"id":"b","name":"Saved B","adapter":"chat"}
        ]},
        "adapters":[{"id":"chat","name":"Chat"}],
        "can_manage":true,"can_set_defaults":true
    }))
    .expect("synthetic configuration");
    state.accept(Arc::new(Reply {
        local: true,
        snapshot: reply,
    }));
    state.select(0);
    state.add(0);
    state.conn[0].set_text("Unsaved duplicate");
    state.conn[3].set_text("a");
    state.select(1);
    state.select(2);
    assert_eq!(state.draft.connections[2].id, "a");
    state
}

#[test]
fn matching_current_duplicate_keeps_its_editor_key_and_undo() {
    let mut state = loaded();
    state.key.insert("synthetic-not-a-secret");
    state.key_for = Some("a".into());
    let before = (state.key.text().len(), state.key.undo_steps());
    assert!(before.0 > 0 && before.1 > 0);
    assert_eq!(state.guard_recovery("alpha", "a"), Ok(()));
    assert_eq!(state.select_recovery("a"), Ok(()));
    assert_eq!((state.key.text().len(), state.key.undo_steps()), before);
    assert_eq!(state.connection, Some(2));
    assert_eq!(state.conn[0].text(), "Unsaved duplicate");
}

#[test]
fn another_selection_refuses_duplicate_ids_without_mutation_but_unique_selection_works() {
    let mut state = loaded();
    state.select(1);
    let before = state.form();
    assert_eq!(state.guard_recovery("alpha", "a"), Ok(()));
    assert_eq!(
        state.select_recovery("a"),
        Err(
            "More than one connection uses that ID. Choose the intended connection before opening its settings."
        )
    );
    assert_eq!(state.connection, Some(1));
    assert_eq!(state.form(), before);
    state.select(2);
    state.conn[3].set_text("unique-unsaved");
    state.select(1);
    assert_eq!(state.guard_recovery("alpha", "a"), Ok(()));
    assert_eq!(state.select_recovery("a"), Ok(()));
    assert_eq!(state.connection, Some(0));
    assert_eq!(state.draft.connections[2].id, "unique-unsaved");
}
