use super::*;
use ev_gui::TestAppContext;

#[ev_gui::test]
fn normal_space_hides_highlights_but_preserves_repeat_search(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys(bindings());
        cx.bind_keys(crate::editor::bindings());
    });
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("hit hit hit".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_input("/hit");
    cx.simulate_keystrokes("enter");
    settle(&editor, cx);
    cx.simulate_keystrokes("space");
    editor.read_with(cx, |e, _| {
        assert!(!e.search.visible);
        assert_eq!(e.cursor(), 4);
        assert_eq!(e.search.ranges, vec![0..3, 4..7, 8..11]);
        assert!(e.search_quads(e.shaped.as_ref().unwrap()).is_empty());
        assert!(!e.dirty());
    });
    cx.simulate_keystrokes("n");
    editor.read_with(cx, |e, _| {
        assert!(e.search.visible);
        assert_eq!(e.cursor(), 8);
        assert!(!e.search_quads(e.shaped.as_ref().unwrap()).is_empty());
    });
    cx.simulate_keystrokes("space shift-n");
    editor.read_with(cx, |e, _| {
        assert!(e.search.visible);
        assert_eq!(e.cursor(), 4);
    });
    cx.simulate_keystrokes("v space");
    editor.read_with(cx, |e, _| assert!(e.search.visible));
    cx.simulate_keystrokes("escape n r space");
    editor.read_with(cx, |e, _| {
        assert_eq!(e.text(), "hit hit  it");
        assert!(e.search.visible);
    });
}

#[ev_gui::test]
fn persistent_find_input_navigates_and_returns_to_document(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys(bindings());
        cx.bind_keys(crate::editor::bindings());
    });
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("hit hit hit".into(), 1, cx));
    cx.update(|window, cx| editor.update(cx, |editor, cx| editor.open_find(window, cx)));
    cx.simulate_input("hit");
    settle(&editor, cx);
    editor.read_with(cx, |e, _| assert_eq!(e.cursor(), 4));
    cx.simulate_keystrokes("enter");
    settle(&editor, cx);
    editor.read_with(cx, |e, _| assert_eq!(e.cursor(), 8));
    cx.simulate_keystrokes("shift-enter");
    settle(&editor, cx);
    editor.read_with(cx, |e, _| assert_eq!(e.cursor(), 4));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| assert!(editor.read(cx).focus.is_focused(window)));
}

#[ev_gui::test]
fn forward_find_reveals_complete_match_lines_above_search_bar(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys(bindings());
        cx.bind_keys(crate::editor::bindings());
    });
    // its own text: a guide's matches move whenever the guide is edited.
    // long rows wrap, so a match's line and its display row differ.
    let text: String = (1..=300)
        .map(|row| match row {
            99 | 132 | 251 => "| Cmd-F | find |\n".to_owned(),
            row if row % 7 == 0 => "wrapped filler ".repeat(20) + "\n",
            _ => "filler\n".to_owned(),
        })
        .collect();
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(text, 1, cx));
    cx.simulate_resize(size(px(900.), px(653.)));
    cx.update(|window, cx| editor.update(cx, |editor, cx| editor.open_find(window, cx)));
    cx.simulate_input("Cmd-F");
    settle(&editor, cx);
    let check = |cx: &mut ev_gui::VisualTestContext, row: usize| {
        cx.redraw();
        let bar = cx.debug_bounds("document-find").unwrap();
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.cursor_line(), row);
            let shaped = editor.shaped.as_ref().unwrap();
            assert!(shaped.bounds.bottom() <= bar.top());
            assert!(shaped.bounds.size.height % shaped.line_height > px(0.));
            let active = &editor.search.ranges[editor.search.active.unwrap()];
            let top = shaped.bounds.origin.y + shaped.position(active.start).y;
            let bottom = top + shaped.line_height;
            assert!(
                top >= shaped.bounds.top(),
                "match top: {top:?}, viewport: {:?}",
                shaped.bounds
            );
            assert!(
                bottom <= shaped.bounds.bottom(),
                "match bottom: {bottom:?}, viewport: {:?}",
                shaped.bounds
            );
            assert!(bottom <= bar.top(), "match must clear the search bar");
            assert!(!editor.search_quads(shaped).is_empty());
        });
    };
    check(cx, 99);
    for row in [132, 251, 99] {
        cx.simulate_keystrokes("enter");
        settle(&editor, cx);
        check(cx, row);
    }
    for row in [251, 132, 99] {
        cx.simulate_keystrokes("shift-enter");
        settle(&editor, cx);
        check(cx, row);
    }
}

#[ev_gui::test]
fn vim_prompt_shift_enter_navigates_previous(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys(bindings());
        cx.bind_keys(crate::editor::bindings());
    });
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("hit hit hit".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_input("/hit");
    settle(&editor, cx);
    editor.read_with(cx, |e, _| assert_eq!(e.cursor(), 4));
    cx.update(|window, cx| {
        window.draw(cx).clear();
        let prompt = editor.read(cx).search.prompt.as_ref().unwrap();
        assert!(
            prompt.focus_handle(cx).is_focused(window),
            "prompt must be focused"
        );
    });
    cx.simulate_keystrokes("shift-enter");
    settle(&editor, cx);
    editor.read_with(cx, |e, _| assert_eq!(e.cursor(), 0));
}

#[ev_gui::test]
fn vim_prompt_buttons_navigate_multiple_hits(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys(bindings());
        cx.bind_keys(crate::editor::bindings());
    });
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("hit hit hit".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_input("/hit");
    settle(&editor, cx);
    cx.update(|window, cx| window.draw(cx).clear());
    let next = cx.debug_bounds("find-next").unwrap();
    cx.simulate_click(next.center(), ev_gui::Modifiers::default());
    editor.read_with(cx, |e, _| {
        assert_eq!(e.cursor(), 8);
        assert!(e.search.prompt.is_some());
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let previous = cx.debug_bounds("find-previous").unwrap();
    cx.simulate_click(previous.center(), ev_gui::Modifiers::default());
    editor.read_with(cx, |e, _| assert_eq!(e.cursor(), 4));
}

#[ev_gui::test]
fn passive_find_transfer_keeps_source_cursor_and_viewport(cx: &mut TestAppContext) {
    let text = format!(
        "hit\n{}hit",
        format!("{}\n", "line ".repeat(100)).repeat(200)
    );
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(text, 1, cx));
    editor.update(cx, |e, cx| {
        e.first_line = 50;
        e.offset = px(7.);
        e.reveal_pending = false;
        e.set_find_state(
            crate::find::State {
                query: "hit".into(),
                visible: true,
            },
            cx,
        );
    });
    settle(&editor, cx);
    editor.read_with(cx, |e, _| {
        assert_eq!(e.cursor(), 0);
        assert_eq!((e.first_line, e.offset), (50, px(7.)));
        assert_eq!(e.search.ranges.len(), 2);
    });
}

#[ev_gui::test]
fn native_search_batch_preserves_document_and_steps(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys(bindings());
        cx.bind_keys(crate::editor::bindings());
    });
    let (editor, cx) =
        cx.add_window_view(|_, cx| FileEditor::new("query one query two query".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_input("/query");
    cx.simulate_keystrokes("enter");
    settle(&editor, cx);
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.text(), "query one query two query");
        assert!(!editor.dirty());
        assert_eq!(editor.cursor(), 10);
    });
    cx.simulate_keystrokes("n");
    editor.read_with(cx, |editor, _| assert_eq!(editor.cursor(), 20));
    cx.simulate_keystrokes("shift-n");
    editor.read_with(cx, |editor, _| assert_eq!(editor.cursor(), 10));
}

fn settle(editor: &Entity<FileEditor>, cx: &mut ev_gui::VisualTestContext) {
    for _ in 0..1000 {
        cx.run_until_parked();
        if editor.read_with(cx, |editor, _| {
            !editor.search.status().contains("searching")
        }) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("search worker timed out");
}

#[ev_gui::test]
fn native_search_wrap_empty_enter_no_match_and_escape(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys(bindings());
        cx.bind_keys(crate::editor::bindings());
    });
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("hit hit hit".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_keystrokes("/");
    cx.simulate_input("hit");
    cx.simulate_keystrokes("tab enter");
    settle(&editor, cx);
    editor.read_with(cx, |e, _| {
        assert_eq!(e.cursor(), 4);
        assert_eq!(e.search.status(), "/hit  2/3");
    });
    cx.simulate_keystrokes("n n");
    editor.read_with(cx, |e, _| assert_eq!(e.cursor(), 0));
    cx.simulate_keystrokes("shift-n");
    editor.read_with(cx, |e, _| assert_eq!(e.cursor(), 8));
    cx.simulate_keystrokes("escape");
    editor.read_with(cx, |e, _| assert!(!e.search.visible));
    cx.simulate_keystrokes("n");
    editor.read_with(cx, |e, _| {
        assert!(e.search.visible);
        assert_eq!(e.cursor(), 0);
    });
    cx.simulate_keystrokes("/ enter");
    settle(&editor, cx);
    editor.read_with(cx, |e, _| assert_eq!(e.cursor(), 4));
    cx.simulate_input("/absent");
    cx.simulate_keystrokes("enter");
    settle(&editor, cx);
    editor.read_with(cx, |e, _| {
        assert_eq!(e.cursor(), 4);
        assert_eq!(e.search.status(), "/absent  no match");
        assert!(!e.dirty());
    });
}

#[ev_gui::test]
fn native_search_cancel_restores_exact_offscreen_view_and_query(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys(bindings());
        cx.bind_keys(crate::editor::bindings());
    });
    let text = format!(
        "hit\n{}hit",
        format!("{}\n", "line ".repeat(100)).repeat(200)
    );
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(text, 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_input("/hit");
    cx.simulate_keystrokes("enter");
    settle(&editor, cx);
    editor.update(cx, |e, _| {
        e.buffer.cursor = 0;
        e.selected = 0..0;
        e.first_line = 50;
        e.offset = px(7.);
        e.reveal_pending = false;
    });
    cx.simulate_input("/line");
    settle(&editor, cx);
    cx.simulate_keystrokes("escape");
    settle(&editor, cx);
    editor.read_with(cx, |e, _| {
        assert_eq!(e.cursor(), 0);
        assert_eq!(e.first_line, 50);
        assert_eq!(e.offset, px(7.));
        assert_eq!(e.search.status(), "/hit  1/2");
        assert!(!e.dirty());
    });
}

#[ev_gui::test]
fn native_search_does_not_intercept_insert_prefix_or_selection(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys(bindings());
        cx.bind_keys(crate::editor::bindings());
    });
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("abc".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_keystrokes("i");
    cx.simulate_input("/nN");
    cx.simulate_keystrokes("escape");
    editor.read_with(cx, |e, _| {
        assert_eq!(e.text(), "/nNabc");
        assert!(e.search.prompt.is_none());
    });
    cx.simulate_keystrokes("d /");
    editor.read_with(cx, |e, _| assert!(e.search.prompt.is_none()));
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("/query");
    editor.read_with(cx, |e, _| {
        assert_eq!(e.text(), "/query");
        assert!(e.search.prompt.is_none());
    });
}

#[ev_gui::test]
fn native_search_query_clipboard_composition_and_grapheme_cursor(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys(bindings());
        cx.bind_keys(crate::editor::bindings());
    });
    let text = "e\u{301} foo e\u{301} foo";
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(text.into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_keystrokes("/");
    cx.write_to_clipboard(ClipboardItem::new_string("wrong\nquery".into()));
    cx.simulate_keystrokes("cmd-v cmd-a");
    cx.simulate_input("\u{301}");
    cx.simulate_keystrokes("enter");
    settle(&editor, cx);
    editor.read_with(cx, |e, _| {
        assert_eq!(e.cursor(), 0);
        assert_eq!(e.search.ranges, vec![1..3, 9..11]);
        assert_eq!(e.text(), text);
    });
    cx.simulate_keystrokes("n");
    editor.read_with(cx, |e, _| assert_eq!(e.cursor(), 8));
}

#[ev_gui::test]
fn native_search_edits_undo_and_replacement_rescan_without_jump(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys(bindings());
        cx.bind_keys(crate::editor::bindings());
    });
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("hit hit".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_input("/hit");
    cx.simulate_keystrokes("enter");
    settle(&editor, cx);
    cx.simulate_keystrokes("i");
    cx.simulate_input("new ");
    cx.simulate_keystrokes("escape");
    settle(&editor, cx);
    editor.read_with(cx, |e, _| {
        assert_eq!(e.cursor(), 7);
        assert_eq!(e.search.ranges, vec![0..3, 8..11]);
    });
    cx.simulate_keystrokes("u");
    settle(&editor, cx);
    editor.read_with(cx, |e, _| {
        assert_eq!(e.text(), "hit hit");
        assert_eq!(e.search.ranges, vec![0..3, 4..7]);
    });
    editor.update(cx, |e, cx| e.replace("x hit".into(), 1, cx));
    settle(&editor, cx);
    editor.read_with(cx, |e, _| {
        assert_eq!(e.cursor(), 0);
        assert_eq!(e.search.ranges, vec![2..5]);
    });
}

#[ev_gui::test]
fn native_search_ime_query_and_prompt_keep_footer_geometry(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys(bindings());
        cx.bind_keys(crate::editor::bindings());
    });
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("one 😀 one 😀".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    let before = editor.read_with(cx, |editor, _| editor.shaped.as_ref().unwrap().bounds);
    cx.simulate_keystrokes("/");
    cx.update(|window, cx| window.draw(cx).clear());
    let input = editor.read_with(cx, |editor, _| editor.search.prompt.clone().unwrap());
    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "😀", Some(2..2), window, cx);
            assert_eq!(input.marked_text_range(window, cx), Some(0..2));
        });
    });
    cx.update(|window, cx| {
        window.draw(cx).clear();
        assert!(input.read(cx).focus_handle(cx).is_focused(window));
    });
    cx.simulate_keystrokes("enter");
    editor.read_with(cx, |e, _| {
        assert!(e.search.prompt.is_some(), "enter during composition");
    });
    cx.simulate_keystrokes("escape");
    editor.read_with(cx, |e, cx| {
        assert!(
            e.search.prompt.is_some(),
            "composition must retain the prompt"
        );
        assert!(input.read(cx).is_composing());
    });
    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.replace_text_in_range(None, "😀", window, cx);
        });
    });
    settle(&editor, cx);
    editor.read_with(cx, |e, _| {
        assert_eq!(e.shaped.as_ref().unwrap().bounds, before);
    });
    cx.simulate_keystrokes("enter");
    settle(&editor, cx);
    editor.read_with(cx, |e, _| {
        assert_eq!(e.cursor(), 4);
        assert_eq!(e.search.ranges, vec![4..8, 13..17]);
        assert!(!e.dirty());
    });
}

#[ev_gui::test]
fn native_search_previews_from_fixed_origin_and_visual_search_does_not_edit(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        cx.bind_keys(bindings());
        cx.bind_keys(crate::editor::bindings());
    });
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("x ab a ab".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_keystrokes("v /");
    cx.simulate_input("a");
    settle(&editor, cx);
    editor.read_with(cx, |e, _| assert_eq!(e.cursor(), 2));
    cx.simulate_input("b");
    settle(&editor, cx);
    editor.read_with(cx, |e, _| {
        assert_eq!(e.cursor(), 2);
        assert_eq!(e.text(), "x ab a ab");
        assert!(e.buffer.visual_mode().is_none());
        assert!(!e.dirty());
    });
    cx.simulate_keystrokes("enter");
    cx.simulate_keystrokes("n");
    editor.read_with(cx, |e, _| assert_eq!(e.cursor(), 7));
}

#[ev_gui::test]
fn native_search_empty_cancel_then_edit_does_not_reuse_old_source(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys(bindings());
        cx.bind_keys(crate::editor::bindings());
    });
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("old old".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_input("/old");
    settle(&editor, cx);
    cx.simulate_keystrokes("escape i");
    cx.simulate_input("new ");
    cx.simulate_keystrokes("escape");
    cx.simulate_input("/new");
    cx.simulate_keystrokes("enter");
    settle(&editor, cx);
    editor.read_with(cx, |e, _| {
        assert_eq!(e.search.ranges, vec![0..3]);
        assert_eq!(e.text(), "new old old");
    });
}

#[ev_gui::test]
fn native_search_paints_only_visible_clipped_matches(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys(bindings());
        cx.bind_keys(crate::editor::bindings());
    });
    let (editor, cx) =
        cx.add_window_view(|_, cx| FileEditor::new("a\t😀e\u{301} hit hit\n".repeat(100), 1, cx));
    cx.simulate_resize(size(px(240.), px(160.)));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_input("/hit");
    cx.simulate_keystrokes("enter");
    settle(&editor, cx);
    editor.read_with(cx, |e, _| {
        let shaped = e.shaped.as_ref().unwrap();
        let quads = e.search_quads(shaped);
        assert!(!quads.is_empty());
        assert!(
            quads
                .iter()
                .all(|quad| quad.bounds.left() >= shaped.bounds.left()
                    && quad.bounds.right() <= shaped.bounds.right())
        );
        assert!(quads.len() < 100);
    });
}

#[ev_gui::test]
fn search_escape_resets_every_visual_mode(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys(bindings());
        cx.bind_keys(crate::editor::bindings());
    });
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("hit hit hit".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    for visual in ["v", "shift-v", "ctrl-v"] {
        cx.simulate_input("/hit");
        cx.simulate_keystrokes("enter");
        settle(&editor, cx);
        cx.simulate_keystrokes(visual);
        cx.simulate_keystrokes("l escape");
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.buffer.visual_mode(), None, "{visual}");
            assert!(!editor.search.visible);
            assert_eq!(editor.text(), "hit hit hit");
            assert!(!editor.dirty());
        });
    }
}

#[ev_gui::test]
fn search_pending_commands_remain_visible(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys(bindings());
        cx.bind_keys(crate::editor::bindings());
    });
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("hit hit hit".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_input("/hit");
    cx.simulate_keystrokes("enter");
    settle(&editor, cx);
    for command in [":", ":q!", "d"] {
        cx.simulate_input(command);
        editor.read_with(cx, |editor, _| {
            assert_eq!(footer::status(editor), command);
            assert_eq!(editor.text(), "hit hit hit");
        });
        cx.simulate_keystrokes("escape");
    }
}

#[ev_gui::test]
fn unmatched_or_empty_preview_restores_origin_before_enter(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys(bindings());
        cx.bind_keys(crate::editor::bindings());
    });
    for empty in [false, true] {
        for accept_before_results in [false, true] {
            let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("x ab".into(), 1, cx));
            cx.update(|window, cx| window.focus(&editor.read(cx).focus));
            cx.simulate_input("/a");
            settle(&editor, cx);
            editor.read_with(cx, |e, _| assert_eq!(e.cursor(), 2));
            if empty {
                cx.simulate_keystrokes("backspace");
            } else {
                cx.simulate_input("z");
            }
            if !accept_before_results {
                settle(&editor, cx);
            }
            cx.simulate_keystrokes("enter");
            settle(&editor, cx);
            editor.read_with(cx, |e, _| {
                assert_eq!(e.cursor(), 0);
                assert_eq!(e.text(), "x ab");
                assert!(!e.dirty());
                assert_eq!(e.search.ranges, [] as [std::ops::Range<usize>; 0]);
            });
        }
    }
}
