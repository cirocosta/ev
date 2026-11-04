use super::*;
use ev_gui::Focusable as _;

fn click(cx: &mut ev_gui::VisualTestContext, selector: &'static str) {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    let at = cx.debug_bounds(selector).expect(selector).center();
    cx.simulate_click(at, ev_gui::Modifiers::default());
    cx.run_until_parked();
}

fn assert_composer_focused(view: &Entity<SessionView>, cx: &mut ev_gui::VisualTestContext) {
    cx.update(|window, cx| {
        let v = view.read(cx);
        assert!(v.files.target.is_none());
        assert!(v.editor.read(cx).focus_handle(cx).is_focused(window));
    });
}

fn save_server(
    view: &Entity<SessionView>,
    cx: &mut ev_gui::TestAppContext,
) -> std::thread::JoinHandle<String> {
    let (client, worker) = server(&FileContent {
        git_head: None,
        path: "a.rs".into(),
        content: "draft".into(),
        version: "v2".into(),
    });
    view.update(cx, |v, _| v.files.target.as_mut().unwrap().client = client);
    worker
}

#[ev_gui::test]
fn hidden_save_and_close_preserves_changes(cx: &mut ev_gui::TestAppContext) {
    let view = view(cx);
    let worker = save_server(&view, cx);
    let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
    cx.run_until_parked();
    view.update(cx, |v, cx| {
        v.save_and_close_file(cx);
        v.files.visible = false;
        v.changing.open = true;
        cx.notify();
    });
    cx.run_until_parked();
    worker.join().unwrap();
    view.read_with(cx, |v, _| {
        assert!(v.files.target.is_none());
        assert!(v.changing.open, "save completion must not leave Changes");
    });
}

#[ev_gui::test]
fn close_confirmation_cancel_keeps_file_and_discard_focuses_composer(
    cx: &mut ev_gui::TestAppContext,
) {
    let view = view(cx);
    let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
    cx.run_until_parked();
    view.update(cx, |v, cx| {
        assert!(v.close_file_view(cx));
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(matches!(v.files.discard, Some(Discard::Close)));
    });
    click(cx, "file-keep");
    cx.update(|window, cx| {
        let v = view.read(cx);
        assert!(v.files.visible);
        assert!(v.files.discard.is_none());
        assert!(v.dirty_file(cx));
        assert_eq!(v.files.editor.as_ref().unwrap().read(cx).text(), "draft");
        assert!(
            v.files
                .editor
                .as_ref()
                .unwrap()
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
    });
    view.update(cx, |v, cx| {
        assert!(v.close_file_view(cx));
    });
    cx.run_until_parked();
    click(cx, "file-discard");
    assert_composer_focused(&view, cx);
}

#[ev_gui::test]
fn close_confirmation_save_focuses_composer(cx: &mut ev_gui::TestAppContext) {
    let view = view(cx);
    let worker = save_server(&view, cx);
    let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
    cx.run_until_parked();
    view.update(cx, |v, cx| {
        assert!(v.close_file_view(cx));
    });
    cx.run_until_parked();
    click(cx, "file-save-close");
    worker.join().unwrap();
    assert_composer_focused(&view, cx);
}

#[ev_gui::test]
fn async_close_does_not_steal_focus_moved_after_save_intent(cx: &mut ev_gui::TestAppContext) {
    let view = view(cx);
    let worker = save_server(&view, cx);
    let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
    cx.run_until_parked();
    let other = cx.update(|_, cx| cx.focus_handle());
    // Move focus before yielding, so completion cannot race this user intent.
    view.update(cx, SessionView::save_and_close_file);
    cx.update(|window, _| other.focus(window));
    cx.run_until_parked();
    worker.join().unwrap();
    view.read_with(cx, |v, _| assert!(v.files.target.is_none()));
    cx.update(|window, _| assert!(other.is_focused(window)));
}

#[ev_gui::test]
fn async_close_with_unchanged_focus_restores_composer(cx: &mut ev_gui::TestAppContext) {
    let view = view(cx);
    let worker = save_server(&view, cx);
    let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.read(cx)
            .files
            .editor
            .as_ref()
            .unwrap()
            .read(cx)
            .focus(window, cx);
    });
    view.update(cx, SessionView::save_and_close_file);
    cx.run_until_parked();
    worker.join().unwrap();
    assert_composer_focused(&view, cx);
}

#[ev_gui::test]
fn force_quit_restores_confirmed_conversation_search_focus(cx: &mut ev_gui::TestAppContext) {
    let view = view(cx);
    view.update(cx, |v, cx| {
        v.files.visible = false;
        cx.notify();
    });
    let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
    cx.run_until_parked();
    let query = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.start_feed_search(window, cx);
            v.feed_search.as_ref().unwrap().editor.clone()
        })
    });
    query.update(cx, |editor, cx| editor.set_text("needle", cx));
    cx.run_until_parked();
    query.update(cx, |_, cx| cx.emit(crate::editor::EditorEvent::Send));
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        let search = v.feed_search.as_ref().unwrap();
        assert_eq!(search.editor.read(cx).text(), "needle");
        assert!(!search.editing);
    });
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.files.visible = true;
            v.focus_open_file(window, cx);
            cx.notify();
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        let v = view.read(cx);
        assert!(v.dirty_file(cx));
        assert!(
            v.files
                .editor
                .as_ref()
                .unwrap()
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
    });
    let editor = view.read_with(cx, |v, _| v.files.editor.clone().unwrap());
    editor.update(cx, |_, cx| cx.emit(FileEditorEvent::ForceQuit));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let v = view.read(cx);
        assert!(!v.files.visible);
        assert!(v.files.target.is_none());
        assert!(v.files.editor.is_none());
        let search = v
            .feed_search
            .as_ref()
            .expect("closing the file retains search");
        assert!(!search.editing);
        assert_eq!(search.editor.read(cx).text(), "needle");
        assert!(v.feed_focus.is_focused(window));
        assert!(!v.editor.read(cx).focus_handle(cx).is_focused(window));
    });
}

#[ev_gui::test]
fn file_failures_keep_drafts_and_offer_operation_specific_recovery(
    cx: &mut ev_gui::TestAppContext,
) {
    for failure in ["load", "save", "claim"] {
        let view = view(cx);
        view.update(cx, |v, cx| v.surface_mode(true, true, cx));
        let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
        cx.run_until_parked();
        let editor = view.read_with(cx, |v, _| v.files.editor.clone().unwrap());
        let claim_error = view.read_with(cx, |v, _| {
            let target = v.files.target.as_ref().unwrap();
            target
                .client
                .claim(&target.session)
                .unwrap_err()
                .to_string()
        });
        view.update(cx, |v, cx| match failure {
            "load" => v.load_file(cx),
            "save" => v.save_file(cx),
            _ => v.claim_file_control(cx),
        });
        cx.run_until_parked();
        view.read_with(cx, |v, cx| {
            assert!(v.files.operation == Operation::Idle);
            assert_eq!(v.files.editor.as_ref(), Some(&editor));
            assert_eq!(editor.read(cx).text(), "draft");
            assert_eq!(v.files.version, "v1");
            match failure {
                "load" => assert!(v.files.notice.starts_with("Could not open a.rs:")),
                "save" => {
                    assert!(v.files.notice.contains("save outcome is unknown"));
                    assert!(v.files.notice.contains("Your draft is kept"));
                }
                _ => assert_eq!(v.files.notice, claim_error),
            }
        });
        assert!(cx.debug_bounds("file-reload").is_some(), "{failure}");
        assert!(cx.debug_bounds("file-copy-draft").is_some(), "{failure}");
        assert_eq!(
            cx.debug_bounds("file-claim").is_some(),
            failure == "claim",
            "{failure}"
        );
        view.update(cx, |v, cx| {
            v.files.operation = Operation::Save;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("file-reload").is_none());
        assert!(cx.debug_bounds("file-claim").is_none());
        view.update(cx, |v, cx| {
            v.files.operation = Operation::Idle;
            v.files.discard = Some(Discard::Reload);
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("file-reload").is_none());
        assert!(cx.debug_bounds("file-claim").is_none());
        click(cx, "file-keep");
        view.read_with(cx, |v, cx| {
            assert_eq!(v.files.notice, "");
            assert!(v.files.discard.is_none());
            assert_eq!(editor.read(cx).text(), "draft");
            assert_eq!(v.files.version, "v1");
        });
        assert!(cx.debug_bounds("file-reload").is_none());
        assert!(cx.debug_bounds("file-claim").is_none());
    }
}

#[ev_gui::test]
fn connection_recovery_depends_on_pending_operation(cx: &mut ev_gui::TestAppContext) {
    for (operation, notice) in [
        (Operation::Idle, ""),
        (
            Operation::Load,
            "Connection changed while loading. Kept the draft; reload to retry.",
        ),
        (
            Operation::Save,
            "Connection changed during save; it may have completed. Kept the draft; verify the remote file before saving again.",
        ),
        (
            Operation::Claim,
            "Connection changed while claiming control; check control before saving.",
        ),
    ] {
        let pending = operation != Operation::Idle;
        let view = view(cx);
        view.update(cx, |v, cx| v.surface_mode(true, true, cx));
        let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
        cx.run_until_parked();
        let generation = view.read_with(cx, |v, _| v.files.generation);
        let client = Client::new(
            ev_client::Endpoint::Socket("/nonexistent/reconnected-editor-test.sock".into()),
            "test",
        );
        view.update(cx, |v, cx| {
            v.files.operation = operation;
            v.refresh_file_client("machine", &client, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |v, cx| {
            assert_eq!(v.files.generation, generation + 1);
            assert!(v.files.operation == Operation::Idle);
            assert_eq!(v.files.notice, notice);
            assert_eq!(v.files.editor.as_ref().unwrap().read(cx).text(), "draft");
            assert_eq!(v.files.version, "v1");
        });
        assert_eq!(cx.debug_bounds("file-reload").is_some(), pending);
        assert_eq!(cx.debug_bounds("file-copy-draft").is_some(), pending);
        assert!(cx.debug_bounds("file-claim").is_none());
        view.update(cx, |v, cx| {
            v.loaded_file(
                FileContent {
                    git_head: None,
                    path: "a.rs".into(),
                    content: "draft".into(),
                    version: "v2".into(),
                },
                1,
                cx,
            );
            cx.notify();
        });
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.files.notice.is_empty()));
        assert!(cx.debug_bounds("file-reload").is_none());
        assert!(cx.debug_bounds("file-claim").is_none());
    }
}

#[ev_gui::test]
fn recovery_actions_replace_the_removed_overflow(cx: &mut ev_gui::TestAppContext) {
    let view = view(cx);
    view.update(cx, |v, cx| {
        v.surface_mode(true, true, cx);
        v.files.recovery = Recovery::Available;
        v.files.notice =
            "Connection changed while loading. Kept the draft; reload to retry.".into();
    });
    let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
    cx.run_until_parked();
    assert!(cx.debug_bounds("file-more").is_none());
    assert!(cx.debug_bounds("file-claim").is_none());
    click(cx, "file-copy-draft");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("draft")
    );
    click(cx, "file-reload");
    view.read_with(cx, |v, _| {
        assert!(matches!(v.files.discard, Some(Discard::Reload)));
    });
    assert!(cx.debug_bounds("file-keep").is_some());
    assert!(cx.debug_bounds("file-discard").is_some());
    click(cx, "file-keep");
    view.update(cx, |v, cx| {
        v.files.recovery = Recovery::Available;
        v.file_saved(
            FileContent {
                git_head: None,
                path: "a.rs".into(),
                content: "draft".into(),
                version: "v2".into(),
            },
            false,
            None,
            cx,
        );
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    view.read_with(cx, |v, _| {
        assert!(
            v.files.recovery == Recovery::Unavailable,
            "successful save must retire recovery controls"
        );
        assert_eq!(v.files.notice, "File saved");
    });
}
