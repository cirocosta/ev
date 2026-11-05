use super::*;

#[ev_gui::test]
fn delete_key_in_normal_mode_deletes(cx: &mut ev_gui::TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("abc".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_keystrokes("delete");
    editor.read_with(cx, |editor, _| assert_eq!(editor.text(), "bc"));
}

#[ev_gui::test]
fn typing_replaces_native_selection_in_normal_mode(cx: &mut ev_gui::TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("abc".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("hello");
    editor.read_with(cx, |editor, _| assert_eq!(editor.text(), "hello"));
}

#[ev_gui::test]
fn visual_arrow_motion_updates_selection(cx: &mut ev_gui::TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("abc".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_keystrokes("v right cmd-c");
    assert_eq!(cx.read_from_clipboard().unwrap().text().unwrap(), "ab");
}

#[ev_gui::test]
fn paste_normalizes_to_document_newlines_and_undoes(cx: &mut ev_gui::TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    for newline in ["\n", "\r\n"] {
        for clipboard_newline in ["\n", "\r\n"] {
            let original = format!("a{newline}b");
            let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(original.clone(), 1, cx));
            cx.update(|window, cx| window.focus(&editor.read(cx).focus));
            cx.write_to_clipboard(ClipboardItem::new_string(format!(
                "x{clipboard_newline}y{clipboard_newline}"
            )));
            cx.simulate_keystrokes("cmd-v");
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.text(), format!("x{newline}y{newline}{original}"));
            });
            cx.simulate_keystrokes("escape u");
            editor.read_with(cx, |editor, _| assert_eq!(editor.text(), original));
        }
    }
}

#[ev_gui::test]
fn viewport_resize_keeps_cursor_visible(cx: &mut ev_gui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("a\n".repeat(30), 1, cx));
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.visible_rows = 25;
            editor.sync_command("G", cx);
        });
        let mut element = FileEditorElement {
            editor: editor.clone(),
        };
        let painted = element.prepaint(
            None,
            Bounds::new(
                point(px(0.), px(0.)),
                size(px(200.), window.line_height() * 3.),
            ),
            &mut (),
            window,
            cx,
        );
        assert!(
            painted.cursor.is_some(),
            "resize must keep active cursor visible"
        );
    });
}

#[ev_gui::test]
fn marked_navigation_finalizes_composition(cx: &mut ev_gui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("ab".into(), 1, cx));
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.sync_command("i", cx);
            editor.replace_and_mark_text_in_range(None, "に", Some(1..1), window, cx);
            editor.move_to(editor.text().len(), cx);
            editor.replace_text_in_range(None, "X", window, cx);
            assert_eq!(editor.text(), "にabX");
        });
    });
}

#[ev_gui::test]
fn vim_motion_resets_native_vertical_goal(cx: &mut ev_gui::TestAppContext) {
    let (editor, cx) =
        cx.add_window_view(|_, cx| FileEditor::new("abcdef\nabcdef\nabcdef".into(), 1, cx));
    editor.update(cx, |editor, cx| {
        editor.sync_command("i", cx);
        editor.move_to(4, cx);
        editor.step_row(true, false, cx);
        assert_eq!(editor.cursor(), 11);
        editor.sync_command("escape", cx);
        editor.sync_command("0", cx);
        editor.sync_command("i", cx);
        assert_eq!(editor.cursor(), 7);
        editor.step_row(true, false, cx);
        assert_eq!(editor.cursor(), 14, "down should keep the new column zero");
    });
}

#[ev_gui::test]
fn native_deletion_finishes_one_undo_step(cx: &mut ev_gui::TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    for (keys, expected) in [
        ("delete", "bc def"),
        ("$ alt-backspace", "abc f"),
        ("$ cmd-backspace", "f"),
        ("cmd-a backspace", ""),
        ("cmd-a delete", ""),
    ] {
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("abc def".into(), 1, cx));
        cx.update(|window, cx| window.focus(&editor.read(cx).focus));
        cx.simulate_keystrokes(keys);
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.text(), expected, "{keys}");
            assert!(!editor.buffer.insert);
        });
        cx.simulate_keystrokes("u");
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.text(), "abc def", "{keys}");
        });
    }
}

#[ev_gui::test]
fn empty_selection_normal_input_still_runs_vim_commands(cx: &mut ev_gui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("abc def".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_input("0x");
    editor.read_with(cx, |editor, _| assert_eq!(editor.text(), "bc def"));
}

#[ev_gui::test]
fn selected_keydown_replaces_instead_of_running_commands(cx: &mut ev_gui::TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("abc".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_keystrokes("cmd-a h");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), "h"));
    cx.simulate_keystrokes("escape u");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), "abc"));
}

#[ev_gui::test]
fn native_selection_and_paste_finalize_marked_text(cx: &mut ev_gui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("😀ab".into(), 1, cx));
    cx.update(|window, cx| {
        editor.update(cx, |e, cx| {
            e.replace_text_in_range(Some(0..2), "に", window, cx);
            assert_eq!(e.text(), "にab");
            e.move_to(0, cx);
            e.replace_and_mark_text_in_range(None, "本", None, window, cx);
            e.select_to(e.text().len(), cx);
            assert!(e.marked.is_none());
            e.replace_text_in_range(None, "X", window, cx);
            assert_eq!(e.text(), "本X");
            e.move_to(0, cx);
            e.replace_and_mark_text_in_range(None, "語", None, window, cx);
            e.insert_from_clipboard("!", window, cx);
            assert_eq!(e.text(), "語!本X");
        });
    });
}

#[test]
fn long_display_segment_retains_tabs_graphemes_and_byte_map() {
    let text = "a\te\u{301}😀".repeat(300);
    for skip in [0, 1, 2, 255, 600, 1199, 1200, 1300] {
        let mut column = 0;
        let mut expected = String::new();
        let mut map = Vec::new();
        let mut end = text.len();
        for (i, (offset, g)) in text.grapheme_indices(true).enumerate().take(skip + 256) {
            let width = if g == "\t" { 4 - column % 4 } else { 1 };
            if i >= skip {
                map.push((offset, expected.len()));
                if g == "\t" {
                    expected.extend(std::iter::repeat_n(' ', width));
                } else {
                    expected.push_str(g);
                }
                end = offset + g.len();
            }
            column += width;
        }
        map.push((end, expected.len()));
        assert_eq!(display_segment(&text, skip), (expected, map), "skip {skip}");
    }
}

#[ev_gui::test]
fn unchanged_viewport_height_preserves_intentional_scroll(cx: &mut ev_gui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("a\n".repeat(30), 1, cx));
    cx.update(|window, cx| {
        editor.update(cx, |e, _| {
            e.visible_rows = 3;
            e.viewport_height = window.line_height() * 3.;
            e.line_height = window.line_height();
            e.first_line = 10;
        });
        let mut element = FileEditorElement {
            editor: editor.clone(),
        };
        element.prepaint(
            None,
            Bounds::new(
                point(px(0.), px(0.)),
                size(px(200.), window.line_height() * 3.),
            ),
            &mut (),
            window,
            cx,
        );
        assert_eq!(editor.read(cx).first_line, 10);
    });
}

#[ev_gui::test]
fn reveal_uses_pixel_height_without_discarding_partial_rows_or_wheel_offsets(
    cx: &mut ev_gui::TestAppContext,
) {
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("line\n".repeat(100), 1, cx));
    cx.update(|window, cx| {
        let height = window.line_height();
        let paint = |height, window: &mut Window, cx: &mut App| {
            FileEditorElement {
                editor: editor.clone(),
            }
            .prepaint(
                None,
                Bounds::new(point(px(12.), px(24.)), size(px(400.), height)),
                &mut (),
                window,
                cx,
            )
        };
        paint(height * 4. - px(5.), window, cx);
        editor.update(cx, |editor, cx| {
            editor.first_line = 10;
            editor.offset = px(0.);
            editor.scroll(ev_gui::ScrollDelta::Pixels(point(px(-3.), px(-7.))), cx);
            let at = editor.buffer.row_start(13);
            editor.move_to(at, cx);
            assert_eq!(
                (editor.first_line, editor.offset),
                (10, px(7.)),
                "a fully visible line must retain the smooth offset"
            );
        });
        paint(height * 4. - px(5.), window, cx);
        assert_eq!(
            (editor.read(cx).first_line, editor.read(cx).offset),
            (10, px(7.))
        );
        // resize within the same rounded-up row count; the active row no longer fits.
        let painted = paint(height * 4. - px(10.), window, cx);
        let shaped = painted.shaped.as_ref().unwrap();
        let top = shaped.position(editor.read(cx).cursor()).y;
        assert!(top >= px(0.) && top + height <= shaped.bounds.size.height);
        let last = shaped.lines.last().unwrap();
        assert!(last.top < shaped.bounds.size.height);
        assert!(
            last.top + height > shaped.bounds.size.height,
            "still paint the partial last row"
        );
        editor.update(cx, |editor, cx| {
            editor.scroll(
                ev_gui::ScrollDelta::Pixels(point(px(-3.), -height * 10. - px(7.))),
                cx,
            );
        });
        let scrolled = {
            let editor = editor.read(cx);
            (
                editor.first_line,
                editor.offset,
                editor.horizontal,
                editor.horizontal_rest,
            )
        };
        paint(height * 4. - px(10.), window, cx);
        let editor = editor.read(cx);
        assert_eq!(
            (
                editor.first_line,
                editor.offset,
                editor.horizontal,
                editor.horizontal_rest
            ),
            scrolled,
            "ordinary prepaint must not undo intentional wheel scrolling"
        );
    });
}

#[ev_gui::test]
fn selecting_does_not_enter_insert_and_command_backspace_still_edits_command(
    cx: &mut ev_gui::TestAppContext,
) {
    cx.update(|cx| cx.bind_keys(bindings()));
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("abc".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_keystrokes("cmd-a");
    editor.read_with(cx, |e, _| assert!(!e.buffer.insert));
    cx.simulate_keystrokes("escape");
    cx.simulate_input(":w");
    cx.simulate_keystrokes("backspace");
    editor.read_with(cx, |e, _| {
        assert_eq!(e.buffer.status(), ":");
        assert_eq!(e.text(), "abc");
    });
}

#[ev_gui::test]
fn normal_and_visual_replace_preserve_clipboard(cx: &mut ev_gui::TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    for (keys, expected) in [("r x", "xbc"), ("v r x", "xbc"), ("v l r x", "xxc")] {
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("abc".into(), 1, cx));
        cx.update(|window, cx| window.focus(&editor.read(cx).focus));
        cx.write_to_clipboard(ClipboardItem::new_string("keep".into()));
        cx.simulate_keystrokes(keys);
        editor.read_with(cx, |e, _| {
            assert_eq!(e.text(), expected, "{keys}");
            assert!(!e.buffer.insert);
            assert!(e.buffer.visual_mode().is_none());
        });
        assert_eq!(cx.read_from_clipboard().unwrap().text().unwrap(), "keep");
        cx.simulate_keystrokes("u");
        editor.read_with(cx, |e, _| assert_eq!(e.text(), "abc", "{keys}"));
    }
}

#[ev_gui::test]
fn replacement_consumes_search_keys_without_opening_prompt(cx: &mut ev_gui::TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys(bindings());
        cx.bind_keys(crate::editor::bindings());
    });
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("abc abc".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_input("/abc");
    cx.simulate_keystrokes("enter");
    for _ in 0..1000 {
        cx.run_until_parked();
        if editor.read_with(cx, |e, _| !e.search.status().contains("searching")) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    editor.read_with(cx, |e, _| assert_eq!(e.search.status(), "/abc  2/2"));
    cx.simulate_keystrokes("0 r /");
    editor.read_with(cx, |e, _| {
        assert_eq!(e.text(), "/bc abc");
        assert!(e.search.prompt.is_none());
        assert!(e.search.status().starts_with("/abc  "));
    });
    cx.simulate_keystrokes("r n");
    editor.read_with(cx, |e, _| {
        assert_eq!(e.text(), "nbc abc");
        assert_eq!(e.cursor(), 0);
        assert!(e.search.prompt.is_none());
        assert!(e.search.status().starts_with("/abc  "));
    });
}

#[ev_gui::test]
fn counted_word_operators_publish_yanked_text(cx: &mut ev_gui::TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    for (keys, expected, yank, insert) in [
        ("d w", "two three four", "one ", false),
        ("2 d w", "three four", "one two ", false),
        ("d 2 w", "three four", "one two ", false),
        ("c w", " two three four", "one", true),
        ("2 c w", " three four", "one two", true),
        ("y w", "one two three four", "one ", false),
        ("2 y w", "one two three four", "one two ", false),
    ] {
        let (editor, cx) =
            cx.add_window_view(|_, cx| FileEditor::new("one two three four".into(), 1, cx));
        cx.update(|window, cx| window.focus(&editor.read(cx).focus));
        cx.write_to_clipboard(ClipboardItem::new_string("old".into()));
        cx.simulate_keystrokes(keys);
        editor.read_with(cx, |e, _| {
            assert_eq!(e.text(), expected, "{keys}");
            assert_eq!(e.buffer.insert, insert, "{keys}");
        });
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().unwrap(),
            yank,
            "{keys}"
        );
    }
}

#[ev_gui::test]
fn empty_delete_motion_preserves_native_clipboard(cx: &mut ev_gui::TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    for keys in ["d 0", "d h"] {
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("abc".into(), 1, cx));
        cx.update(|window, cx| window.focus(&editor.read(cx).focus));
        cx.write_to_clipboard(ClipboardItem::new_string("KEEP".into()));
        cx.simulate_keystrokes(keys);
        editor.read_with(cx, |e, _| {
            assert_eq!(e.text(), "abc", "{keys}");
            assert_eq!(e.cursor(), 0, "{keys}");
            assert!(!e.buffer.insert, "{keys}");
        });
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().unwrap(),
            "KEEP",
            "{keys}"
        );
    }
}

#[ev_gui::test]
fn horizontal_wheel_stays_within_visible_text(cx: &mut ev_gui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("short\n".repeat(100), 1, cx));
    cx.simulate_resize(size(px(400.), px(300.)));
    cx.run_until_parked();
    editor.update(cx, |editor, cx| {
        editor.scroll(ev_gui::ScrollDelta::Pixels(point(px(-1000.), px(-20.))), cx);
        assert_eq!(editor.horizontal, 0);
        assert_eq!(editor.horizontal_rest, px(0.));
        assert!(editor.first_line > 0);
    });
    editor.update(cx, |editor, cx| editor.replace("wide ".repeat(30), 1, cx));
    cx.run_until_parked();
    editor.update(cx, |editor, cx| {
        editor.scroll(ev_gui::ScrollDelta::Pixels(point(px(-1000.), px(0.))), cx);
        assert!(editor.horizontal > 0);
    });
    cx.simulate_resize(size(px(2000.), px(300.)));
    cx.run_until_parked();
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.horizontal, 0);
        assert_eq!(editor.horizontal_rest, px(0.));
    });
}

#[ev_gui::test]
fn horizontal_overflow_handles_tabs_unicode_and_truncated_lines(cx: &mut ev_gui::TestAppContext) {
    for (text, overflow) in [
        (String::new(), false),
        ("a\t😀e\u{301}z".into(), false),
        ("a\t😀e\u{301}z".repeat(40), true),
        ("x".repeat(1000), true),
    ] {
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(text, 1, cx));
        cx.simulate_resize(size(px(400.), px(300.)));
        cx.run_until_parked();
        editor.update(cx, |editor, cx| {
            editor.scroll(ev_gui::ScrollDelta::Pixels(point(px(-40.), px(0.))), cx);
            assert_eq!(editor.horizontal > 0, overflow);
        });
        editor.update(cx, |editor, cx| editor.replace("short".into(), 1, cx));
        cx.run_until_parked();
        editor.update(cx, |editor, cx| {
            editor.scroll(ev_gui::ScrollDelta::Pixels(point(px(-100.), px(0.))), cx);
            assert_eq!(editor.horizontal, 0);
            assert_eq!(editor.horizontal_rest, px(0.));
        });
    }
}

#[ev_gui::test]
fn horizontal_clamp_keeps_the_end_of_line_insert_caret_visible(cx: &mut ev_gui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("x".repeat(80), 1, cx));
    cx.run_until_parked();
    let width = editor.read_with(cx, |editor, _| {
        editor.shaped.as_ref().unwrap().lines[0]
            .layout
            .unwrapped_layout
            .width
    });
    cx.simulate_resize(size(width + GUTTER, px(300.)));
    editor.update(cx, |editor, cx| editor.sync_command("A", cx));
    cx.run_until_parked();
    editor.read_with(cx, |editor, _| {
        let shaped = editor.shaped.as_ref().unwrap();
        let x = shaped.bounds.left() + shaped.position(editor.cursor()).x;
        assert!(
            x + editor.caret() <= shaped.bounds.right(),
            "caret {x:?}, viewport {:?}",
            shaped.bounds
        );
    });
}

#[ev_gui::test]
fn visual_yank_can_be_put_and_undone(cx: &mut ev_gui::TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("abc".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_keystrokes("v l y p");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.text(), "aabbc");
        assert_eq!(editor.cursor(), 2);
        assert!(!editor.buffer.insert);
    });
    cx.simulate_keystrokes("u");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.text(), "abc");
        assert_eq!(editor.cursor(), 0);
    });
    cx.simulate_keystrokes("ctrl-r");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.text(), "aabbc");
        assert_eq!(editor.cursor(), 2);
    });
}

#[ev_gui::test]
fn normal_put_respects_graphemes_line_endings_and_insert_mode(cx: &mut ev_gui::TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    for (source, text, keys, expected) in [
        ("😀z", "é", "p", "😀éz"),
        ("abc", "X", "P", "Xabc"),
        ("abc", "X", "$ p", "abcX"),
        ("", "X", "p", "X"),
        ("a\r\nb", "X\nY", "p", "aX\r\nY\r\nb"),
        ("abc", "X", "i p", "pabc"),
        ("abc", "X", "r p", "pbc"),
    ] {
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(source.into(), 1, cx));
        cx.update(|window, cx| window.focus(&editor.read(cx).focus));
        cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
        cx.simulate_keystrokes(keys);
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.text(), expected, "{keys}");
        });
    }
}

#[ev_gui::test]
fn visual_operators_publish_yanked_text(cx: &mut ev_gui::TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    for (key, expected, insert) in [
        ("d", "c", false),
        ("x", "c", false),
        ("c", "c", true),
        ("y", "abc", false),
    ] {
        let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("abc".into(), 1, cx));
        cx.update(|window, cx| window.focus(&editor.read(cx).focus));
        cx.write_to_clipboard(ClipboardItem::new_string("old".into()));
        cx.simulate_keystrokes(&format!("v l {key}"));
        editor.read_with(cx, |e, _| {
            assert_eq!(e.text(), expected, "{key}");
            assert_eq!(e.buffer.insert, insert, "{key}");
        });
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().unwrap(),
            "ab",
            "{key}"
        );
    }
}
