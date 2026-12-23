use ev_live::{ProviderError, Providers};

use super::{Files, State, providers, store};

/// A confirmed reload gives the edits up only for what it reads: with no
/// answer they are still on screen, and still unsaved.
#[test]
fn a_reload_that_fails_keeps_the_edits_unsaved() {
    let reply = Providers {
        snapshot: ev_protocol::providers::Snapshot::default(),
        local: true,
    };
    let mut state = providers::Providers::default();
    let ticket = state.begin_load("alpha").expect("read starts");
    state.answered(
        ticket,
        providers::Kind::Load,
        Err(ProviderError::new("no route")),
    );
    assert!(!state.dirty, "nothing was read, so nothing is edited");
    let ticket = state.begin_load("alpha").expect("read starts");
    state.answered(ticket, providers::Kind::Load, Ok(reply.into()));
    assert!(!state.dirty);
    state.roles[0][0].set_text("gpt-b");
    state.recompute();
    assert!(state.dirty);
    state.confirm_reload = true;
    // as the confirmed Reload does
    state.dirty = false;
    let ticket = state.begin_load("alpha").expect("reload starts");
    state.answered(
        ticket,
        providers::Kind::Load,
        Err(ProviderError::new("no route")),
    );
    assert!(state.dirty);
    assert!(!state.confirm_reload, "the next Reload asks again");
}

#[test]
fn only_current_successful_settings_answers_publish_dictation_policy() {
    let dir = tempfile::tempdir().expect("scratch");
    let path = dir.path().join("settings.json");
    std::fs::write(&path, br#"{"dictation":true}"#).expect("settings");
    let mut state = State::new(Files {
        settings: Some(path),
        shortcuts: None,
    });
    let (ticket, path) = state.begin_load().expect("read starts");
    let snapshot = store::load(path).expect("snapshot");
    assert_eq!(state.loaded(ticket + 1, Ok(snapshot.clone())), None);
    assert!(state.busy, "stale answer cannot end the current read");
    assert_eq!(state.loaded(ticket, Ok(snapshot.clone())), Some(true));
    state.general.dictation_on = false;
    state.general.dirty = true;
    let (ticket, _, _) = state.begin_save().expect("save starts");
    assert_eq!(state.saved(ticket - 1, Ok(snapshot.clone())), None);
    assert!(state.busy);
    assert!(
        !state.general.dictation_on,
        "stale answer preserves the draft"
    );
    assert_eq!(state.saved(ticket, Err("write refused".into())), None);
    assert!(
        !state.general.dictation_on,
        "failed save preserves the draft"
    );
    assert!(state.general.dirty);
    let (ticket, _, _) = state.begin_save().expect("retry starts");
    // even if the draft has changed since the write, effects follow its answer.
    assert_eq!(state.saved(ticket, Ok(snapshot)), Some(true));
    assert!(state.general.dictation_on);
    let (ticket, _) = state.begin_load().expect("reload starts");
    assert_eq!(state.loaded(ticket, Err("read refused".into())), None);
    assert!(
        state.general.dictation_on,
        "failed read preserves accepted state"
    );
}
