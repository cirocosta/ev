//! Deterministic completion order at the recovery-specific presentation boundary.
use super::*;
use crate::root::recovery_tests::setup;
use ev_gui::TestAppContext;

fn key(id: u64) -> Key {
    ("mac".into(), format!("{id:032x}"))
}

#[ev_gui::test]
fn recovery_late_read_preserves_text_without_closing_reopened_panel(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    let opening = root.read_with(cx, |root, _| root.persistence.recovery_opening);
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    let focus = cx.update(|window, cx| window.focused(cx).unwrap());
    let discard = std::path::PathBuf::from("new-confirmation");
    root.update(cx, |root, cx| {
        root.persistence.discard_recovery = Some(discard.clone());
        root.finish_draft_read(
            "old-recovery".into(),
            opening,
            Ok(Some((
                serde_json::to_string(&key(6)).unwrap(),
                "late recovered text".into(),
            ))),
            cx,
        );
        assert!(root.recovery_open());
        assert_eq!(root.persistence.discard_recovery.as_ref(), Some(&discard));
        assert_eq!(root.selected, Some(key(7)));
        assert!(
            root.retained[&key(6)]
                .read(cx)
                .box_text(cx)
                .contains("late recovered text")
        );
        // A completed old discard still updates the file index, not a newer confirmation.
        root.persistence.recoveries.push("old-discard".into());
        root.finish_draft_read("old-discard".into(), opening, Ok(None), cx);
        assert!(!root.persistence.recoveries.contains(&"old-discard".into()));
        assert_eq!(root.persistence.discard_recovery.as_ref(), Some(&discard));
    });
    cx.run_until_parked();
    cx.update(|window, _| assert!(focus.is_focused(window)));
}

#[ev_gui::test]
fn recovery_late_read_after_close_does_not_select_or_steal_focus(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    let opening = root.read_with(cx, |root, _| root.persistence.recovery_opening);
    cx.simulate_keystrokes("escape");
    root.update(cx, |root, cx| {
        root.finish_draft_read(
            "old-recovery".into(),
            opening,
            Ok(Some((
                serde_json::to_string(&key(6)).unwrap(),
                "late text".into(),
            ))),
            cx,
        );
        assert!(!root.recovery_open());
        assert_eq!(root.selected, Some(key(7)));
        assert!(
            root.retained[&key(6)]
                .read(cx)
                .box_text(cx)
                .contains("late text")
        );
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        assert!(
            root.read(cx).retained[&key(7)]
                .read(cx)
                .box_focused(window, cx)
        );
    });
}

#[ev_gui::test]
fn recovery_close_never_overrides_newer_modal_or_focus_owner(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    cx.update(|window, cx| root.update(cx, |root, cx| root.open_connection(false, window, cx)));
    cx.run_until_parked();
    let focus = cx.update(|window, cx| window.focused(cx).unwrap());
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    cx.update(|window, _| assert!(focus.is_focused(window)));
    root.read_with(cx, |root, _| assert!(root.connection.is_some()));
    root.update(cx, Root::show_recovery_drafts);
    root.read_with(cx, |root, _| {
        assert!(!root.recovery_open(), "cannot open over another modal");
    });
}

#[ev_gui::test]
fn recovery_close_rejects_unmounted_return_handle(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    cx.update(|window, cx| {
        root.update(cx, |root, cx| {
            // A retained handle is not necessarily in the old frame's focus tree.
            let detached = cx.focus_handle();
            assert!(!root.focus.contains(&detached, window));
            root.persistence.recovery_focus.as_mut().unwrap().prior = Some(detached);
        });
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        assert!(
            root.read(cx).retained[&key(7)]
                .read(cx)
                .box_focused(window, cx)
        );
    });
}

#[ev_gui::test]
fn recovery_matching_read_selects_and_requests_recovered_composer(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    root.update(cx, |root, cx| {
        root.finish_draft_read(
            "recovery".into(),
            root.persistence.recovery_opening,
            Ok(Some((
                serde_json::to_string(&key(6)).unwrap(),
                "file recovered text".into(),
            ))),
            cx,
        );
    });
    cx.run_until_parked();
    root.read_with(cx, |root, _| {
        assert!(!root.recovery_open());
        assert_eq!(root.selected, Some(key(6)));
    });
    cx.update(|window, cx| {
        assert!(
            root.read(cx).retained[&key(6)]
                .read(cx)
                .box_focused(window, cx)
        );
    });
}

#[ev_gui::test]
fn recovery_completion_does_not_override_a_newer_plain_focus_owner(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    cx.update(|window, cx| window.focus(&root.read(cx).focus));
    root.update(cx, |root, cx| {
        root.finish_draft_read(
            "recovery".into(),
            root.persistence.recovery_opening,
            Ok(Some((
                serde_json::to_string(&key(6)).unwrap(),
                "preserved data".into(),
            ))),
            cx,
        );
    });
    cx.run_until_parked();
    root.read_with(cx, |root, cx| {
        assert_eq!(root.selected, Some(key(7)));
        assert!(root.recovery_open());
        assert!(
            root.retained[&key(6)]
                .read(cx)
                .box_text(cx)
                .contains("preserved data")
        );
    });
    cx.update(|window, cx| assert!(root.read(cx).focus.is_focused(window)));
}

#[ev_gui::test]
fn recovery_close_after_prior_file_editor_unmount_uses_mounted_composer(cx: &mut TestAppContext) {
    use ev_gui::Focusable as _;
    let (root, cx) = setup(cx);
    let session = root.read_with(cx, |root, _| root.session.clone().unwrap());
    session.update(cx, |view, cx| {
        view.show_file("note.rs", "clean file".into(), cx);
    });
    cx.run_until_parked();
    let editor = session.read_with(cx, |view, _| view.file_editor().unwrap());
    let prior = cx.update(|window, cx| {
        editor.read(cx).focus(window, cx);
        editor.read(cx).focus_handle(cx)
    });
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.persistence
                .recovery_focus
                .as_ref()
                .unwrap()
                .prior
                .as_ref(),
            Some(&prior)
        );
    });
    session.update(cx, |view, cx| assert!(view.close_file_view(cx)));
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    cx.update(|window, cx| assert!(!root.read(cx).focus.contains(&prior, window)));
    // Reacquire the recovery surface through its dimmer, then explicitly close.
    cx.simulate_click(
        ev_gui::point(ev_gui::px(5.), ev_gui::px(200.)),
        ev_gui::Modifiers::default(),
    );
    cx.simulate_keystrokes("cmd-alt-shift-r");
    cx.run_until_parked();
    cx.update(|window, cx| {
        assert!(!prior.is_focused(window));
        assert!(session.read(cx).box_focused(window, cx));
        assert!(
            root.read(cx)
                .focus
                .contains(&window.focused(cx).unwrap(), window)
        );
    });
}

#[ev_gui::test]
fn recovery_completed_discard_preserves_a_newer_confirmation_in_same_opening(
    cx: &mut TestAppContext,
) {
    let (root, cx) = setup(cx);
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    root.update(cx, |root, cx| {
        let newer = std::path::PathBuf::from("newer-confirmation");
        root.persistence.discard_recovery = Some(newer.clone());
        root.finish_draft_read(
            "old-discard".into(),
            root.persistence.recovery_opening,
            Ok(None),
            cx,
        );
        assert_eq!(root.persistence.discard_recovery, Some(newer.clone()));
        root.finish_draft_read(newer, root.persistence.recovery_opening, Ok(None), cx);
        assert!(root.persistence.discard_recovery.is_none());
    });
}
