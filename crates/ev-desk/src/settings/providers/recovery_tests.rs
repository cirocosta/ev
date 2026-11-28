//! recovery guards use current form identity and never discard a pending key.

use super::*;

fn reply() -> Arc<Reply> {
    Arc::new(Reply { local:true, snapshot:serde_json::from_value(serde_json::json!({
        "config":{"connections":[{"id":"a","name":"A","adapter":"chat"},{"id":"b","name":"B","adapter":"chat"}]},
        "can_manage":true,"can_set_defaults":true
    })).expect("synthetic configuration") })
}

fn loaded() -> Providers {
    let mut p = Providers {
        machine: Some("alpha".into()),
        ..Providers::default()
    };
    p.accept(reply());
    p.select(0);
    p
}

#[test]
fn fresh_configuration_has_no_invalid_form_and_exact_load_acceptance_keeps_the_latest_target() {
    let mut p = Providers::default();
    assert_eq!(p.guard_recovery("alpha", "a"), Ok(()));
    let ticket = p.begin_load("alpha").expect("initial read");
    p.recover_after_load("alpha".into(), "a".into(), ticket);
    assert_eq!(p.recovery_ticket("alpha"), Some(ticket));
    p.recover_after_load("alpha".into(), "b".into(), ticket);
    assert!(p.take_recovery_load(ticket, Kind::Save).is_none());
    assert!(p.take_recovery_load(ticket + 1, Kind::Load).is_none());
    p.machine = Some("beta".into());
    assert!(p.take_recovery_load(ticket, Kind::Load).is_none());
    p.machine = Some("alpha".into());
    let target = p
        .take_recovery_load(ticket, Kind::Load)
        .expect("exact accepted read");
    assert_eq!(&*target.connection, "b");
    p.answered(ticket, Kind::Load, Ok(reply()));
    assert_eq!(p.select_recovery(&target.connection), Ok(()));
    assert_eq!(p.connection, Some(1));
    assert!(p.take_recovery_load(ticket, Kind::Load).is_none());
}

#[test]
fn the_edited_current_id_is_authoritative_and_same_target_keeps_key_and_undo() {
    let mut p = loaded();
    p.key.insert("synthetic-not-a-secret");
    p.key_for = Some("a".into());
    let before = (p.key.text().len(), p.key.undo_steps());
    assert_eq!(p.guard_recovery("alpha", "a"), Ok(()));
    assert_eq!(p.select_recovery("a"), Ok(()));
    assert_eq!((p.key.text().len(), p.key.undo_steps()), before);
    assert!(p.guard_recovery("alpha", "b").is_err());
    p.conn[3].set_text("renamed");
    assert!(p.guard_recovery("alpha", "a").is_err());
    assert!(
        p.select_recovery("a").is_err(),
        "the stale draft ID cannot select a renamed form"
    );
    assert_eq!(p.draft.connections[0].id, "a");
    assert_eq!(p.conn[3].text(), "renamed");
    assert_eq!((p.key.text().len(), p.key.undo_steps()), before);
}

#[test]
fn same_machine_edits_survive_selection_and_cross_machine_or_invalid_budget_refuses() {
    let mut p = loaded();
    p.conn[0].set_text("edited A");
    assert!(p.guard_recovery("beta", "b").is_err());
    assert_eq!(p.machine.as_deref(), Some("alpha"));
    assert_eq!(p.guard_recovery("alpha", "b"), Ok(()));
    assert_eq!(p.select_recovery("b"), Ok(()));
    assert_eq!(p.draft.connections[0].name, "edited A");
    p.roles[1][2].set_text("invalid-budget");
    assert!(p.guard_recovery("alpha", "a").is_err());
    assert_eq!(p.roles[1][2].text(), "invalid-budget");
    assert_eq!(p.connection, Some(1));
}

#[test]
fn unrelated_load_key_and_save_answers_cannot_overwrite_the_recovery_notice() {
    for kind in [Kind::Load, Kind::Key, Kind::Save] {
        let mut p = loaded();
        p.set_recovery_notice(Some("The recovery was refused; the current edits stay."));
        let ticket = p.begin_call().expect("unrelated pending call");
        p.answered(ticket, kind, Err(ProviderError::new("synthetic refusal")));
        assert_eq!(
            p.recovery_notice(),
            Some("The recovery was refused; the current edits stay.")
        );
        let ticket = p.begin_call().expect("another pending call");
        p.answered(ticket, kind, Ok(reply()));
        assert_eq!(
            p.recovery_notice(),
            Some("The recovery was refused; the current edits stay.")
        );
    }
}
