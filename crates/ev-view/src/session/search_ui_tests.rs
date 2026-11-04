use super::*;
use ev_client::{Client, Endpoint};
use ev_gui::{AppContext, TestAppContext, VisualTestContext};

fn session(cx: &mut TestAppContext) -> (Entity<SessionView>, &mut VisualTestContext) {
    cx.update(|cx| cx.bind_keys(crate::editor::bindings()));
    let view = cx.new(|cx| {
        let (_tx, rx) = async_channel::unbounded();
        let view = SessionView::with_feed(
            "machine".into(),
            "session".into(),
            Client::new(
                Endpoint::Socket("/nonexistent/search-test.sock".into()),
                "test",
            ),
            crate::subagent::Clients::default(),
            rx,
            cx,
        );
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
        let old_generation = view.search_generation;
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
        assert!(view.search_restore.is_some());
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
                generation: view.search_generation,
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
        assert!(view.search_restore.is_some());
    });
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
            view.changing.open = true;
            for editing in [true, false] {
                view.feed_search.as_mut().unwrap().editing = editing;
                window.focus(&cx.focus_handle());
                view.focus_box(window, cx);
                assert!(
                    view.changing.focus.is_focused(window),
                    "visible Changes keeps focus when retained search editing={editing}"
                );
            }
        });
    });
}
