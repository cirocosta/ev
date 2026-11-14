use super::*;
use ev_gui::{AppContext, TestAppContext, VisualTestContext};

fn session(cx: &mut TestAppContext) -> (Entity<SessionView>, &mut VisualTestContext) {
    cx.update(|cx| {
        cx.bind_keys(crate::editor::bindings());
        crate::shortcuts::init(cx);
        let mut panes = crate::layout::Panes::of(cx);
        panes.inspector_open = false;
        cx.set_global(panes);
    });
    let view = cx.new(|cx| {
        let view = crate::session::closed_view("machine", "session", cx);
        view.editor.update(cx, |editor, cx| {
            editor.set_text("first line\nsecond line", cx);
        });
        view
    });
    let (_, cx) = cx.add_window_view(|_, _| Host(view.clone()));
    (view, cx)
}

struct Host(Entity<SessionView>);
impl ev_gui::Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

#[ev_gui::test]
fn query_enter_and_escape_preserve_multiline_draft_without_submitting(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    let original = view.read_with(cx, |view, _| view.editor.clone());
    cx.update(|window, cx| view.update(cx, |view, cx| view.start_feed_search(window, cx)));
    let query = view.read_with(cx, |view, _| {
        view.feed_search.as_ref().unwrap().editor.clone()
    });
    assert_ne!(original.entity_id(), query.entity_id());
    original.update(cx, |_, cx| {
        for event in [
            EditorEvent::Send,
            EditorEvent::Queue,
            EditorEvent::Interrupt,
            EditorEvent::EditDraft,
            EditorEvent::Pasted,
        ] {
            cx.emit(event);
        }
    });
    view.read_with(cx, |view, _| {
        assert!(view.feed_search.is_some());
        assert!(view.draft.is_none());
        assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    cx.simulate_input("needle");
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, cx| {
        assert!(!view.feed_search.as_ref().unwrap().editing);
        assert_eq!(view.editor.read(cx).text(), "first line\nsecond line");
        assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
        assert!(view.submitting.is_none());
    });
    view.update(cx, SessionView::cancel_feed_search);
    view.read_with(cx, |view, cx| {
        assert!(view.feed_search.is_none());
        assert_eq!(view.editor.entity_id(), original.entity_id());
        assert_eq!(view.editor.read(cx).text(), "first line\nsecond line");
    });
}

#[ev_gui::test]
fn cancel_edit_restores_committed_query_and_rejects_stale_results(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    cx.update(|window, cx| view.update(cx, |view, cx| view.start_feed_search(window, cx)));
    view.update(cx, |view, cx| {
        let editor = view.feed_search.as_ref().unwrap().editor.clone();
        editor.update(cx, |editor, cx| editor.set_text("kept", cx));
        view.confirm_feed_search(cx);
    });
    cx.update(|window, cx| view.update(cx, |view, cx| view.start_feed_search(window, cx)));
    view.update(cx, |view, cx| {
        let editor = view.feed_search.as_ref().unwrap().editor.clone();
        editor.update(cx, |editor, cx| editor.set_text("discarded", cx));
        view.preview_feed_search(cx);
        let old_generation = view.search.generation;
        view.cancel_feed_search(cx);
        let revision = view.feed_search.as_ref().unwrap().sources.revision();
        view.accept_feed_search(
            search::Results {
                generation: old_generation,
                revision,
                query: search::Query::new("discarded"),
                hits: vec![],
                capped: false,
            },
            cx,
        );
        let state = view.feed_search.as_ref().unwrap();
        assert!(!state.editing);
        assert_eq!(state.query, "kept");
        assert_eq!(state.editor.read(cx).text(), "kept");
        assert!(view.search.restore.is_some());
    });
}

#[ev_gui::test]
fn no_match_keeps_editing_and_restores_fixed_origin(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    cx.update(|window, cx| view.update(cx, |view, cx| view.start_feed_search(window, cx)));
    view.update(cx, |view, cx| {
        let revision = view.feed_search.as_ref().unwrap().sources.revision();
        view.accept_feed_search(
            search::Results {
                generation: view.search.generation,
                revision,
                query: search::Query::new("missing"),
                hits: vec![],
                capped: false,
            },
            cx,
        );
        let state = view.feed_search.as_ref().unwrap();
        assert!(state.editing);
        assert!(state.active.is_none());
        assert!(view.search.restore.is_some());
    });
}

#[ev_gui::test]
fn search_command_opens_an_independent_query_without_submitting(cx: &mut TestAppContext) {
    for click in [false, true] {
        let (view, cx) = session(cx);
        view.update(cx, |view, cx| view.set_box("/search", cx));
        view.read_with(cx, |view, _| assert!(view.feed_search.is_none()));
        if click {
            cx.update(|window, cx| window.draw(cx).clear());
            let chip = cx.debug_bounds("composer-command-0").unwrap();
            cx.simulate_click(chip.center(), ev_gui::Modifiers::default());
        } else {
            cx.update(|window, cx| view.read(cx).focus_box(window, cx));
            cx.update(|window, cx| window.draw(cx).clear());
            cx.simulate_keystrokes("enter");
        }
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        view.read_with(cx, |view, cx| {
            let state = view.feed_search.as_ref().expect("command starts search");
            assert!(state.editing);
            assert_eq!(state.editor.read(cx).text(), "");
            assert_eq!(view.editor.read(cx).text(), "");
            assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
            assert!(view.submitting.is_none());
        });
        cx.update(|window, cx| {
            view.read_with(cx, |view, cx| {
                assert!(
                    view.feed_search
                        .as_ref()
                        .unwrap()
                        .editor
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
                );
            });
        });
        cx.simulate_input("needle");
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |view, cx| {
            assert!(view.feed_search.is_none());
            assert_eq!(view.editor.read(cx).text(), "");
            assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
        });
    }
}

#[ev_gui::test]
fn rejected_search_command_preserves_its_draft(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    view.update(cx, |view, cx| {
        view.set_box("/search", cx);
        view.open_changes(cx);
        let before = view.editor.read(cx).draft_snapshot().unwrap();
        view.command(crate::commands::Command::Search, None, cx);
        assert!(view.feed_search.is_none());
        assert_eq!(view.editor.read(cx).draft_snapshot().unwrap(), before);
        assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
    });
}

#[ev_gui::test]
fn search_footer_shares_mode_layout_without_message_controls(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    cx.update(|window, cx| view.update(cx, |view, cx| view.start_feed_search(window, cx)));
    for width in [280., 460., 1200.] {
        cx.simulate_resize(ev_gui::size(px(width), px(600.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        let field = cx.debug_bounds("feed-search-field").unwrap();
        let footer = cx.debug_bounds("composer-footer").unwrap();
        let indicator = cx.debug_bounds("composer-mode-indicator-Search").unwrap();
        assert!(footer.top() >= field.bottom());
        assert!(indicator.left() >= footer.left() && indicator.right() <= footer.right());
        assert!(cx.debug_bounds("composer-mode-icon").is_none());
        assert!(cx.debug_bounds("composer-send-button").is_none());
        assert!(cx.debug_bounds("composer-model-menu").is_none());
    }
}

#[ev_gui::test]
fn retained_search_does_not_take_focus_from_visible_file(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.start_feed_search(window, cx);
            view.stage_file_draft(cx);
            view.files.visible = true;
            view.focus_open_file(window, cx);
            let file_focus = window.focused(cx).expect("file editor takes focus");
            for editing in [true, false] {
                view.feed_search.as_mut().unwrap().editing = editing;
                window.focus(&cx.focus_handle());
                view.focus_box(window, cx);
                assert_eq!(
                    window.focused(cx),
                    Some(file_focus.clone()),
                    "visible file keeps focus when retained search editing={editing}"
                );
            }
        });
    });
}

#[ev_gui::test]
fn retained_search_does_not_take_focus_from_visible_changes(cx: &mut TestAppContext) {
    let (view, cx) = session(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.start_feed_search(window, cx);
            view.open_changes(cx);
            for editing in [true, false] {
                view.feed_search.as_mut().unwrap().editing = editing;
                window.focus(&cx.focus_handle());
                view.focus_box(window, cx);
                assert!(
                    view.changes_tab()
                        .unwrap()
                        .read(cx)
                        .focus
                        .is_focused(window),
                    "visible Changes keeps focus when retained search editing={editing}"
                );
            }
        });
    });
}

fn tool_hit(entry: usize, kind: search::Kind, at: usize) -> search::Hit {
    let document = search::DocumentId {
        entry,
        item: 0,
        kind,
    };
    search::Hit {
        document,
        leaf: 0,
        block: 0,
        range: at..at + 1,
    }
}

#[test]
fn only_a_change_tool_rows_read_lays_out_and_from_its_entry() {
    let was = [
        tool_hit(1, search::Kind::Tool, 0),
        tool_hit(4, search::Kind::Assistant, 0),
        tool_hit(5, search::Kind::Tool, 0),
    ];
    // answers come and go and a tool hit moves within its output.
    let same = [
        tool_hit(1, search::Kind::Tool, 9),
        tool_hit(5, search::Kind::Tool, 9),
        tool_hit(6, search::Kind::Stream, 0),
    ];
    assert_eq!(changed_tool_rows(&was, None, &same, None), None);
    let more = [
        tool_hit(1, search::Kind::Tool, 0),
        tool_hit(5, search::Kind::Tool, 0),
        tool_hit(5, search::Kind::Tool, 9),
    ];
    assert_eq!(changed_tool_rows(&was, None, &more, None), Some(5));
    let gone = [tool_hit(5, search::Kind::Tool, 0)];
    assert_eq!(changed_tool_rows(&was, None, &gone, None), Some(1));
    let active = tool_hit(1, search::Kind::Tool, 0);
    assert_eq!(
        changed_tool_rows(&was, Some(&active), &was, Some(&was[2])),
        Some(1)
    );
    assert_eq!(
        changed_tool_rows(&was, Some(&active), &was, Some(&active)),
        None
    );
}
