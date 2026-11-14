use super::*;
use ev_gui::{Focusable, KeyBinding, TestAppContext, VisualTestContext};
use std::{cell::Cell, rc::Rc};

struct DraftSession(Entity<SessionView>);

impl Render for DraftSession {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

fn session<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
) -> (Entity<SessionView>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        cx.bind_keys(crate::editor::bindings());
        cx.bind_keys(crate::file_editor::bindings());
        cx.bind_keys(crate::draft_editor::bindings());
        cx.bind_keys([KeyBinding::new(
            "ctrl-g",
            crate::editor::EditDraft,
            Some("Editor && Composer"),
        )]);
    });
    let view = cx.new(|cx| {
        let mut view = crate::session::closed_view("machine", "session", cx);
        let events = [
            serde_json::json!({"type": "session", "session": {"id": "session", "cwd": "/w",
                "settings": {"model": "m", "permissions": "full-access"}}}),
            serde_json::json!({"type": "message", "message": {
                "role": "assistant", "text": "The conversation remains above the draft."}}),
        ];
        let batch = events
            .into_iter()
            .enumerate()
            .map(|(i, mut event)| {
                event["seq"] = (i as u64 + 1).into();
                event["time"] = "2026-10-19T00:00:00Z".into();
                crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(
                    serde_json::from_value(event).unwrap(),
                )))
            })
            .collect();
        view.apply(batch, cx);
        view.editor
            .update(cx, |editor, cx| editor.set_text(text, cx));
        view
    });
    let (_, cx) = cx.add_window_view(|_, _| DraftSession(view.clone()));
    cx.simulate_resize(ev_gui::size(px(1000.), px(800.)));
    cx.update(|window, cx| {
        view.read_with(cx, |view, cx| {
            window.focus(&view.editor.read(cx).focus_handle(cx));
        });
    });
    draw(cx);
    (view, cx)
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
}

#[ev_gui::test]
fn draft_replaces_only_the_composer_and_returns_focus_without_submitting(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "original");
    let submissions = Rc::new(Cell::new(0));
    view.update(cx, |view, cx| {
        let submissions = submissions.clone();
        cx.subscribe(&view.editor, move |_, _, event, _| {
            if matches!(
                event,
                crate::editor::EditorEvent::Send | crate::editor::EditorEvent::Queue
            ) {
                submissions.set(submissions.get() + 1);
            }
        })
        .detach();
    });
    cx.simulate_keystrokes("ctrl-g");
    draw(cx);
    view.read_with(cx, |view, _| {
        assert!(view.draft.is_some());
        assert!(view.composer_hidden());
    });
    cx.update(|window, cx| {
        view.read_with(cx, |view, cx| assert!(!view.box_focused(window, cx)));
    });
    let split = cx.debug_bounds("draft-split").unwrap();
    let feed = cx.debug_bounds("draft-feed").unwrap();
    let region = cx.debug_bounds("draft-region").unwrap();
    let editor = cx.debug_bounds("draft-editor").unwrap();
    assert_eq!(feed.top(), split.top());
    assert!(feed.size.height > px(0.));
    assert_eq!(feed.bottom(), region.top());
    let transcript = cx.debug_bounds("transcript-column").unwrap();
    assert!(transcript.size.height > px(0.));
    assert!(transcript.top() >= feed.top());
    assert!(transcript.bottom() <= feed.bottom());
    assert_eq!(region.bottom(), split.bottom());
    assert!((f32::from(region.size.height) / f32::from(split.size.height) - 0.5).abs() < 0.01);
    assert!(editor.top() >= region.top());
    assert_eq!(editor.bottom(), region.bottom());
    assert!(cx.debug_bounds("draft-resize").unwrap().size.height > px(0.));
    cx.simulate_keystrokes("i");
    cx.simulate_input("edited ");
    cx.simulate_keystrokes("cmd-enter");
    draw(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.draft.is_none());
        assert!(!view.composer_hidden());
        assert_eq!(view.editor.read(cx).text(), "edited original");
        assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
    });
    cx.update(|window, cx| {
        view.read_with(cx, |view, cx| assert!(view.box_focused(window, cx)));
    });
    assert!(cx.debug_bounds("session-composer").unwrap().size.height > px(0.));
    assert_eq!(submissions.get(), 0, "saving must not emit Send or Queue");
}

#[ev_gui::test]
fn edit_draft_precedes_slash_routing_and_hidden_composer_actions_are_refused(
    cx: &mut TestAppContext,
) {
    let (view, cx) = session(cx, "/changes");
    view.read_with(cx, |view, _| assert!(view.slash.items.is_some()));
    cx.simulate_keystrokes("ctrl-g");
    draw(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            assert!(view.draft.is_some());
            assert!(!view.changing.open(), "EditDraft must not execute /changes");
            for (queue, take) in [(false, false), (true, false), (false, true)] {
                view.send(queue, take, cx);
            }
            assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
            assert!(view.attaching.pending.is_empty());
            assert_eq!(view.editor.read(cx).text(), "/changes");
            assert!(!view.changing.open());
        });
    });
}

#[ev_gui::test]
fn dirty_draft_survives_escape_and_close_until_saved(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "original");
    cx.simulate_keystrokes("ctrl-g");
    draw(cx);
    let draft = view.read_with(cx, |view, _| view.draft.as_ref().unwrap().view.entity_id());
    let renders = view.read_with(cx, |view, cx| view.panes.transcript_renders(cx));
    cx.simulate_keystrokes("i");
    cx.simulate_input("retained ");
    draw(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.dirty_draft(cx));
        assert!(view.file_blocks_close(cx));
        assert_eq!(view.editor.read(cx).text(), "original");
        assert_eq!(view.panes.transcript_renders(cx), renders);
    });
    cx.simulate_keystrokes("escape cmd-w");
    draw(cx);
    assert!(cx.debug_bounds("draft-close-confirmation").is_some());
    view.read_with(cx, |view, cx| {
        assert_eq!(view.draft.as_ref().unwrap().view.entity_id(), draft);
        assert!(view.dirty_draft(cx));
        assert!(view.file_blocks_close(cx));
        assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
    });
    cx.simulate_keystrokes("cmd-enter");
    draw(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.draft.is_none());
        assert_eq!(view.editor.read(cx).text(), "retained original");
        assert!(!view.file_blocks_close(cx));
    });
}

#[ev_gui::test]
fn deleting_origin_rejects_draft_save_without_losing_edits(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "original");
    cx.simulate_keystrokes("ctrl-g");
    draw(cx);
    cx.simulate_keystrokes("i");
    cx.simulate_input("retained ");
    view.update(cx, |view, cx| view.set_file_deleting(true, cx));
    cx.simulate_keystrokes("cmd-enter");
    draw(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.draft.is_some());
        assert!(view.dirty_draft(cx));
        assert!(view.file_blocks_close(cx));
        assert_eq!(view.editor.read(cx).text(), "original");
        assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
    });
    // re-enabling the origin lets the same unsaved text be recovered.
    view.update(cx, |view, cx| view.set_file_deleting(false, cx));
    cx.simulate_keystrokes("cmd-enter");
    draw(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.draft.is_none());
        assert_eq!(view.editor.read(cx).text(), "retained original");
        assert!(!view.file_blocks_close(cx));
    });
}

#[ev_gui::test]
fn back_closes_visible_changes_before_the_retained_draft(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "original");
    cx.simulate_keystrokes("ctrl-g i");
    cx.simulate_input("retained ");
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| view.update(cx, |view, cx| view.toggle_changes(window, cx)));
    view.update(cx, |view, cx| {
        assert!(view.changing.open());
        assert!(view.close_overlay(cx));
        assert!(!view.changing.open());
        assert!(view.dirty_draft(cx));
    });
    // root's Back action also restores focus to the visible session surface.
    cx.update(|window, cx| view.read(cx).focus_box(window, cx));
    draw(cx);
    cx.simulate_keystrokes("cmd-enter");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.box_text(cx), "retained original");
    });
}

#[ev_gui::test]
fn initial_draft_transfer_preserves_whitespace(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "");
    for text in ["  message\n\n", " \t\n"] {
        view.update(cx, |view, cx| {
            view.set_box("", cx);
            view.accept_initial(None, text, cx);
            assert_eq!(view.box_text(cx), text);
        });
    }
}

#[ev_gui::test]
fn draft_search_keys_do_not_reach_the_session_composer(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "hit hit hit");
    let commands = Rc::new(Cell::new(0));
    view.update(cx, |view, cx| {
        let commands = commands.clone();
        cx.subscribe(&view.editor, move |_, _, event, _| {
            if matches!(
                event,
                crate::editor::EditorEvent::Send
                    | crate::editor::EditorEvent::Queue
                    | crate::editor::EditorEvent::Interrupt
            ) {
                commands.set(commands.get() + 1);
            }
        })
        .detach();
    });
    cx.simulate_keystrokes("ctrl-g");
    draw(cx);
    let original = view.read_with(cx, |view, _| view.draft.as_ref().unwrap().view.entity_id());
    for key in ["enter", "escape", "cmd-enter"] {
        cx.simulate_input("/hit");
        cx.simulate_keystrokes(key);
        draw(cx);
        view.read_with(cx, |view, cx| {
            assert_eq!(view.draft.as_ref().unwrap().view.entity_id(), original);
            assert!(!view.dirty_draft(cx));
            assert_eq!(view.editor.read(cx).text(), "hit hit hit");
            assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
        });
    }
    assert_eq!(commands.get(), 0);
}

#[ev_gui::test]
fn composer_escape_requests_stop_without_sending_its_draft(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "keep this draft");
    view.update(cx, |view, cx| {
        view.transcript.state.turn = Some("running".into());
        view.escape(cx);
        assert_eq!(view.steering.stopping.as_deref(), Some("running"));
        assert_eq!(view.editor.read(cx).text(), "keep this draft");
        assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
    });
    cx.update(|window, cx| {
        view.read_with(cx, |view, cx| assert!(view.box_focused(window, cx)));
    });
}

#[ev_gui::test]
fn composer_input_handler_survives_cached_frames_and_escape(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "");
    cx.update(|_, cx| {
        cx.bind_keys([KeyBinding::new(
            "escape",
            crate::editor::Interrupt,
            Some("Editor && Composer"),
        )]);
    });
    let mut expected = String::new();
    for (index, letter) in "native draft i".chars().enumerate() {
        if index == 7 {
            cx.simulate_keystrokes("escape");
            cx.simulate_resize(ev_gui::size(px(680.), px(800.)));
        }
        for _ in 0..4 {
            view.update(cx, |view, cx| view.panes.redraw_transcript(cx));
            cx.update(|window, _| window.refresh());
            draw(cx);
        }
        cx.simulate_input(&letter.to_string());
        expected.push(letter);
        draw(cx);
        cx.update(|window, cx| {
            view.read_with(cx, |view, cx| {
                assert!(view.box_focused(window, cx));
                assert_eq!(view.editor.read(cx).text(), expected);
                assert!(view.steering.stopping.is_none());
                assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
            });
        });
    }
}

#[ev_gui::test]
fn footer_has_no_key_hint_and_the_keys_still_act(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "");
    let custom = [
        ("composer.send", Some("ctrl-enter")),
        ("composer.queue", Some("alt-enter")),
        ("composer.edit", Some("ctrl-o")),
    ];
    for (values, send, queue, edit) in [
        (&[][..], "enter", "cmd-enter", "ctrl-g"),
        (&custom[..], "ctrl-enter", "alt-enter", "ctrl-o"),
    ] {
        cx.update(|_, cx| crate::shortcuts::tests::install_values(values, cx));
        for (running, width) in [(false, 1000.), (true, 1000.), (false, 280.), (true, 280.)] {
            cx.simulate_resize(ev_gui::size(px(width), px(800.)));
            view.update(cx, |view, cx| {
                view.transcript.state.turn = running.then(|| "running".into());
                cx.notify();
            });
            draw(cx);
            let case = format!("{send}, running {running}, width {width}");
            assert!(cx.debug_bounds("composer-hint").is_none(), "{case}");
            let footer = cx.debug_bounds("composer-footer").expect(&case);
            let button = cx.debug_bounds("composer-send-button").expect(&case);
            assert_eq!(button.right(), footer.right(), "{case}");
            for (key, mode) in [(send, ev_protocol::STEER), (queue, ev_protocol::QUEUE)] {
                view.update(cx, |view, cx| view.set_box("hello", cx));
                cx.simulate_keystrokes(key);
                // the fixture's client has no server: the input comes back unsent.
                view.update(cx, |view, _| {
                    let input = view.unsent.take().expect(key);
                    assert_eq!((input.text.as_str(), input.mode.as_str()), ("hello", mode));
                    view.notice = None;
                });
            }
            cx.simulate_keystrokes(edit);
            draw(cx);
            view.update(cx, |view, cx| {
                assert!(view.editing_draft(), "{case}");
                assert!(view.close_draft(cx));
            });
            draw(cx);
            cx.update(|window, cx| {
                view.read_with(cx, |view, cx| {
                    window.focus(&view.editor.read(cx).focus_handle(cx));
                });
            });
        }
    }
    // a listed command still explains itself in the footer.
    view.update(cx, |view, cx| view.set_box("/mo", cx));
    draw(cx);
    assert!(cx.debug_bounds("composer-hint").is_some());
}
