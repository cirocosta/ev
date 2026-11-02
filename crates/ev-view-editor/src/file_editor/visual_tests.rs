use super::*;
use gpui::TestAppContext;

#[gpui::test]
fn visual_line_keys_select_yank_and_delete(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("one\ntwo\nthree".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_keystrokes("shift-v j cmd-c");
    assert_eq!(
        cx.read_from_clipboard().unwrap().text().unwrap(),
        "one\ntwo\n"
    );
    cx.simulate_keystrokes("d");
    editor.read_with(cx, |editor, _| assert_eq!(editor.text(), "three"));
    cx.simulate_keystrokes("u");
    editor.read_with(cx, |editor, _| assert_eq!(editor.text(), "one\ntwo\nthree"));
}

#[gpui::test]
fn visual_block_copy_is_not_a_contiguous_slice(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    let (editor, cx) =
        cx.add_window_view(|_, cx| FileEditor::new("abcd\nefgh\nijkl".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_keystrokes("l ctrl-v j l cmd-c");
    assert_eq!(cx.read_from_clipboard().unwrap().text().unwrap(), "bc\nfg");
    cx.simulate_keystrokes("escape x");
    editor.read_with(cx, |editor, _| assert_eq!(editor.text(), "abcd\nefh\nijkl"));
}

#[gpui::test]
fn linewise_change_keeps_a_line_for_inserted_text(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    let (editor, cx) =
        cx.add_window_view(|_, cx| FileEditor::new("one\r\ntwo\r\nthree".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_keystrokes("shift-v c");
    cx.simulate_input("new");
    cx.simulate_keystrokes("escape");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.text(), "new\r\ntwo\r\nthree");
    });
    cx.simulate_keystrokes("u");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.text(), "one\r\ntwo\r\nthree");
    });
}

#[gpui::test]
fn ctrl_e_scrolls_one_row_and_only_moves_a_cursor_that_would_leave_view(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("ab\ncd\nef\ngh".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    editor.update(cx, |editor, _| {
        editor.first_line = 0;
        editor.visible_rows = 2;
    });
    cx.simulate_keystrokes("ctrl-e");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.first_line, 1);
        assert_eq!(editor.cursor(), 3);
        assert!(!editor.dirty());
    });
    cx.simulate_keystrokes("ctrl-e");
    editor.read_with(cx, |editor, _| assert_eq!(editor.first_line, 2));
}

#[gpui::test]
fn scrolling_onto_a_short_row_does_not_select_its_newline(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("abcd\nx\nend".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_keystrokes("$ ctrl-e v d");
    editor.read_with(cx, |editor, _| assert_eq!(editor.text(), "abcd\n\nend"));
}

#[gpui::test]
fn block_change_repeats_typing_and_undoes_as_one_step(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("abc\ndef".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_keystrokes("ctrl-v j c");
    cx.simulate_input("X");
    cx.simulate_keystrokes("escape");
    editor.read_with(cx, |editor, _| assert_eq!(editor.text(), "Xbc\nXef"));
    cx.simulate_keystrokes("u");
    editor.read_with(cx, |editor, _| assert_eq!(editor.text(), "abc\ndef"));
}

#[gpui::test]
fn visual_highlights_clip_to_rows_and_keep_the_active_cursor(cx: &mut TestAppContext) {
    let (editor, cx) =
        cx.add_window_view(|_, cx| FileEditor::new("abcd\nefgh\nijkl\nmnop".into(), 1, cx));
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.sync_command("V", cx);
            editor.sync_command("G", cx);
            editor.first_line = 1;
            editor.visible_rows = 2;
            editor.viewport_height = window.line_height() * 2.;
            editor.line_height = window.line_height();
        });
        let mut element = FileEditorElement {
            editor: editor.clone(),
        };
        let painted = element.prepaint(
            None,
            None,
            Bounds::new(
                point(px(0.), px(0.)),
                size(px(200.), window.line_height() * 2.),
            ),
            &mut (),
            window,
            cx,
        );
        let shaped = painted.shaped.as_ref().unwrap();
        assert_eq!(painted.selection.len(), 2);
        assert!(
            painted.cursor.is_none(),
            "active end is below this viewport"
        );
        assert_eq!(shaped.cover(&(0..1)), Vec::<Bounds<Pixels>>::new());
        assert_eq!(shaped.cover(&(15..16)), Vec::<Bounds<Pixels>>::new());
        editor.update(cx, |editor, cx| editor.sync_command("k", cx));
        let painted = element.prepaint(
            None,
            None,
            Bounds::new(
                point(px(0.), px(0.)),
                size(px(200.), window.line_height() * 2.),
            ),
            &mut (),
            window,
            cx,
        );
        assert!(
            painted.cursor.is_some(),
            "visual mode keeps its active cursor"
        );
    });
}

#[gpui::test]
fn scroll_keys_do_not_modify_insert_mode_or_move_visible_cursor(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("a\nb\nc".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_keystrokes("j ctrl-e");
    editor.read_with(cx, |editor, _| {
        assert_eq!((editor.first_line, editor.cursor()), (1, 2));
    });
    cx.simulate_keystrokes("i ctrl-e ctrl-v");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.mode(), "INSERT");
        assert_eq!(editor.first_line, 1);
        assert_eq!(editor.text(), "a\nb\nc");
    });
}

#[gpui::test]
fn finishing_block_change_emits_the_replicated_edit(cx: &mut TestAppContext) {
    use std::{cell::Cell, rc::Rc};

    cx.update(|cx| cx.bind_keys(bindings()));
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("abc\ndef".into(), 1, cx));
    let changes = Rc::new(Cell::new(0));
    let observed = changes.clone();
    cx.update(|window, cx| {
        window.focus(&editor.read(cx).focus);
        cx.subscribe(&editor, move |_, event: &FileEditorEvent, _| {
            if *event == FileEditorEvent::Changed {
                observed.set(observed.get() + 1);
            }
        })
        .detach();
    });
    cx.simulate_keystrokes("ctrl-v j c");
    cx.simulate_input("X");
    let before = changes.get();
    cx.simulate_keystrokes("escape");
    assert_eq!(changes.get(), before + 1);
}

#[gpui::test]
fn ctrl_e_preserves_block_columns_across_tabs(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("abcd\n\txy".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_keystrokes("l ctrl-v ctrl-e cmd-c");
    assert_eq!(cx.read_from_clipboard().unwrap().text().unwrap(), "b\n\t");
}

#[gpui::test]
fn linewise_delete_removes_a_final_empty_row(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("one\r\n".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_keystrokes("shift-g shift-v d");
    editor.read_with(cx, |editor, _| assert_eq!(editor.text(), "one"));
    cx.simulate_keystrokes("u");
    editor.read_with(cx, |editor, _| assert_eq!(editor.text(), "one\r\n"));
}

#[gpui::test]
fn visual_case_input_routes_once_without_clipboard_changes(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("ß AB\r\nİ".into(), 1, cx));
    cx.update(|window, cx| {
        window.focus(&editor.read(cx).focus);
        cx.write_to_clipboard(ClipboardItem::new_string("sentinel".into()));
    });
    cx.simulate_keystrokes("v shift-u");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), "SS AB\r\nİ"));
    cx.simulate_keystrokes("u");
    cx.simulate_input("vU");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), "SS AB\r\nİ"));
    cx.simulate_keystrokes("shift-v u");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), "ss ab\r\nİ"));
    assert_eq!(
        cx.read_from_clipboard().unwrap().text().unwrap(),
        "sentinel"
    );
    cx.simulate_keystrokes("u u");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), "ß AB\r\nİ"));
    cx.simulate_keystrokes("shift-v s");
    cx.simulate_input("new");
    cx.simulate_keystrokes("escape");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), "new\r\nİ"));
    cx.simulate_keystrokes("u");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), "ß AB\r\nİ"));
}

#[gpui::test]
fn visual_gq_routes_keys_and_input_without_yanking(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    let original = format!("\t{}\r\n\tmore  words\r\nend", "a".repeat(76));
    let expected = format!("\t{}\r\n\tmore words\r\nend", "a".repeat(76));
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(original.clone(), 1, cx));
    cx.update(|window, cx| {
        window.focus(&editor.read(cx).focus);
        cx.write_to_clipboard(ClipboardItem::new_string("sentinel".into()));
    });
    cx.simulate_keystrokes("v j g q");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), expected));
    assert_eq!(
        cx.read_from_clipboard().unwrap().text().unwrap(),
        "sentinel"
    );
    cx.simulate_keystrokes("u");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), original));
    cx.simulate_input("Vjgq");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), expected));
    cx.simulate_keystrokes("u ctrl-r");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), expected));
}

#[gpui::test]
fn join_viewport_keys_and_native_input(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    let (editor, cx) =
        cx.add_window_view(|_, cx| FileEditor::new("one\r\n  two\r\nthree".into(), 1, cx));
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_keystrokes("v j shift-j");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), "one two\r\nthree"));
    cx.simulate_keystrokes("u g g");
    cx.simulate_input("VjJ");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), "one two\r\nthree"));
    cx.simulate_keystrokes("u g g shift-j");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), "one two\r\nthree"));
}
