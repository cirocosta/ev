use super::*;
use ev_gui::{TestAppContext, VisualTestContext};
use std::{cell::RefCell, rc::Rc, time::Duration};

fn setup<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
) -> (Entity<FileEditor>, &'a mut VisualTestContext) {
    cx.update(|cx| cx.bind_keys(bindings()));
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(text.into(), 1, cx));
    cx.update(|window, cx| {
        window.activate_window();
        window.focus(&editor.read(cx).focus);
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    (editor, cx)
}

#[ev_gui::test]
fn quick_kj_finishes_insert_without_changing_text_or_history(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx, "😀draft");
    cx.simulate_keystrokes("a");
    cx.simulate_input("hello");
    cx.simulate_keystrokes("k");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), "😀hellokdraft"));
    cx.executor().advance_clock(Duration::from_millis(199));
    cx.simulate_keystrokes("j");
    editor.read_with(cx, |e, _| {
        assert_eq!(e.text(), "😀hellodraft");
        assert_eq!(e.mode(), "NORMAL");
        assert_eq!(e.cursor(), "😀hell".len());
    });
    cx.simulate_keystrokes("u");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), "😀draft"));
    cx.simulate_keystrokes("ctrl-r");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), "😀hellodraft"));
    cx.simulate_keystrokes("i k j");
    cx.simulate_keystrokes("u");
    editor.read_with(cx, |e, _| {
        assert_eq!(e.text(), "😀draft", "kj adds no undo step");
    });
}

#[ev_gui::test]
fn slow_kj_and_a_lone_k_are_literal(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx, "");
    cx.simulate_keystrokes("i k");
    editor.read_with(cx, |e, _| {
        assert_eq!(e.text(), "k");
        assert!(e.dirty());
    });
    cx.executor().advance_clock(Duration::from_millis(201));
    cx.simulate_keystrokes("j");
    editor.read_with(cx, |e, _| {
        assert_eq!(e.text(), "kj");
        assert_eq!(e.mode(), "INSERT");
    });
}

#[ev_gui::test]
fn kj_boundary_and_noop_insert_preserve_redo(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx, "original");
    cx.simulate_keystrokes("x u i k");
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.simulate_keystrokes("j");
    editor.read_with(cx, |e, _| {
        assert_eq!(e.mode(), "NORMAL");
        assert_eq!(e.text(), "original");
        assert!(!e.dirty());
    });
    cx.simulate_keystrokes("ctrl-r");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), "riginal"));
}

#[ev_gui::test]
fn explicit_replacement_and_unmark_break_kj(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx, "");
    cx.simulate_keystrokes("i k");
    cx.update(|window, cx| {
        editor.update(cx, |e, cx| {
            e.replace_text_in_range(Some(1..1), "j", window, cx);
        });
    });
    cx.simulate_keystrokes("k");
    cx.update(|window, cx| {
        editor.update(cx, |e, cx| e.unmark_text(window, cx));
    });
    cx.simulate_keystrokes("j");
    editor.read_with(cx, |e, _| {
        assert_eq!(e.mode(), "INSERT");
        assert_eq!(e.text(), "kjkj");
    });
}

actions!(mapping_tests, [GlobalShortcut]);

#[ev_gui::test]
fn global_shortcuts_break_kj_even_without_changing_editor_state(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx, "");
    cx.update(|_, cx| {
        cx.bind_keys([KeyBinding::new("cmd-alt-=", GlobalShortcut, None)]);
        cx.on_action(|_: &GlobalShortcut, _| {});
    });
    cx.simulate_keystrokes("i k cmd-alt-= j");
    editor.read_with(cx, |e, _| {
        assert_eq!(e.mode(), "INSERT");
        assert_eq!(e.text(), "kj");
    });
}

#[ev_gui::test]
fn intervening_keys_break_kj_even_when_the_cursor_returns(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx, "");
    for (keys, expected) in [
        ("i k left right j", "kj"),
        ("i k backspace j", "j"),
        ("i k shift-j", "kJ"),
        ("i k escape a j", "kj"),
        ("i k k j", "k"),
        ("i k cmd-c j", "kj"),
        ("i k cmd-x j", "kj"),
        ("i k cmd-s j", "kj"),
        ("i k down j", "kj"),
    ] {
        editor.update(cx, |e, cx| e.replace(String::new(), 1, cx));
        cx.simulate_keystrokes(keys);
        editor.read_with(cx, |e, _| assert_eq!(e.text(), expected, "{keys}"));
    }
}

#[ev_gui::test]
fn paste_batches_selection_and_ime_do_not_trigger_kj(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx, "");
    cx.simulate_keystrokes("i");
    cx.update(|window, cx| {
        editor.update(cx, |e, cx| e.replace_text_in_range(None, "kj", window, cx));
    });
    cx.write_to_clipboard(ClipboardItem::new_string("kj".into()));
    cx.simulate_keystrokes("cmd-v k");
    cx.write_to_clipboard(ClipboardItem::new_string("j".into()));
    cx.simulate_keystrokes("cmd-v");
    editor.read_with(cx, |e, _| {
        assert_eq!(e.text(), "kjkjkj");
        assert_eq!(e.mode(), "INSERT");
    });
    cx.simulate_keystrokes("k");
    cx.update(|window, cx| {
        editor.update(cx, |e, cx| {
            e.replace_and_mark_text_in_range(None, "j", None, window, cx);
            e.replace_text_in_range(None, "j", window, cx);
            assert_eq!(e.mode(), "INSERT");
            assert_eq!(e.text(), "kjkjkjkj");
            e.select_everything(cx);
            e.replace_text_in_range(None, "k", window, cx);
            e.replace_text_in_range(None, "j", window, cx);
            assert_eq!(e.mode(), "INSERT");
            assert_eq!(e.text(), "kj");
        });
    });
}

#[ev_gui::test]
fn focus_loss_and_document_navigation_break_kj(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx, "");
    cx.simulate_keystrokes("i k");
    cx.update(|window, cx| {
        window.blur();
        window.draw(cx).clear();
    });
    cx.update(|window, cx| window.focus(&editor.read(cx).focus));
    cx.simulate_keystrokes("j");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), "kj"));
    cx.simulate_keystrokes("k");
    editor.update(cx, |e, cx| e.navigate(1, cx));
    cx.simulate_keystrokes("a j");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), "kjjk"));
}

#[ev_gui::test]
fn normal_enter_saves_but_insert_visual_and_ex_keep_their_meaning(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx, "draft");
    let events = Rc::new(RefCell::new(Vec::new()));
    cx.update(|_, cx| {
        let observed = events.clone();
        cx.subscribe(&editor, move |_, event: &FileEditorEvent, _| {
            observed.borrow_mut().push(*event);
        })
        .detach();
    });
    cx.simulate_keystrokes("enter");
    assert_eq!(*events.borrow(), [FileEditorEvent::Save]);
    cx.simulate_keystrokes("v enter");
    cx.simulate_input(":unknown");
    cx.simulate_keystrokes("enter d enter");
    assert_eq!(*events.borrow(), [FileEditorEvent::Save]);
    cx.simulate_keystrokes("i enter space");
    editor.read_with(cx, |e, _| assert_eq!(e.text(), "\n draft"));
    cx.simulate_keystrokes("escape enter");
    assert_eq!(events.borrow().last(), Some(&FileEditorEvent::Save));
    assert_eq!(
        events
            .borrow()
            .iter()
            .filter(|e| **e == FileEditorEvent::Save)
            .count(),
        2
    );
}
