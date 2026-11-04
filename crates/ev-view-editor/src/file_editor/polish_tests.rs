use super::*;
use ev_gui::{Modifiers, ScrollDelta, TestAppContext};

struct LargeType(Entity<FileEditor>);

impl Render for LargeType {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .text_size(px(24.))
            .line_height(px(36.))
            .child(self.0.clone())
    }
}

#[ev_gui::test]
fn code_metrics_do_not_inherit_surrounding_type(cx: &mut TestAppContext) {
    let editor = cx.new(|cx| FileEditor::new("a\t😀z\n".repeat(100), 1, cx));
    let (_, cx) = cx.add_window_view(|_, _| LargeType(editor.clone()));
    cx.run_until_parked();
    editor.read_with(cx, |editor, _| {
        let shaped = editor.shaped.as_ref().unwrap();
        assert_eq!(shaped.line_height, px(20.));
        assert_eq!(shaped.lines[0].layout.unwrapped_layout.font_size, px(13.));
        assert_eq!(shaped.bounds.left(), GUTTER);
    });
}

#[ev_gui::test]
fn footer_clicks_do_not_start_selection_or_move_the_cursor(cx: &mut TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("one\ntwo".into(), 1, cx));
    for text in ["one\ntwo", ""] {
        editor.update(cx, |editor, cx| {
            editor.replace(text.into(), 1, cx);
            editor.move_to(text.len(), cx);
        });
        cx.run_until_parked();
        let footer = editor.read_with(cx, |editor, _| editor.footer.center());
        cx.simulate_mouse_down(footer, MouseButton::Left, Modifiers::default());
        editor.read_with(cx, |editor, _| {
            assert!(!editor.selecting);
            assert_eq!(editor.cursor(), text.len());
        });
        cx.simulate_mouse_up(footer, MouseButton::Left, Modifiers::default());
    }
}

#[ev_gui::test]
fn a_drag_released_over_the_footer_stops_selecting(cx: &mut TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("one\ntwo".into(), 1, cx));
    cx.run_until_parked();
    let at = editor.read_with(cx, |editor, _| {
        editor.shaped.as_ref().unwrap().bounds.origin + point(px(0.), px(10.))
    });
    let footer = editor.read_with(cx, |editor, _| editor.footer.center());
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    editor.read_with(cx, |editor, _| assert!(editor.selecting));
    cx.simulate_mouse_move(footer, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(footer, MouseButton::Left, Modifiers::default());
    editor.read_with(cx, |editor, _| assert!(!editor.selecting));
}

#[ev_gui::test]
fn compact_type_keeps_scrolled_unicode_hit_testing_aligned(cx: &mut TestAppContext) {
    let row = format!("{}\t😀z\n", "a".repeat(80));
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(row.repeat(100), 1, cx));
    cx.simulate_resize(size(px(400.), px(300.)));
    editor.update(cx, |editor, cx| {
        editor.move_to(81, cx);
    });
    cx.run_until_parked();
    editor.update(cx, |editor, cx| {
        editor.scroll(ScrollDelta::Pixels(point(px(0.), px(-25.))), cx);
    });
    cx.run_until_parked();
    let target = row.len() * 2 + 81;
    let at = editor.read_with(cx, |editor, _| {
        assert!(editor.horizontal > 0);
        assert_eq!(editor.offset, px(5.));
        let shaped = editor.shaped.as_ref().unwrap();
        let at = shaped.bounds.origin + shaped.position(target) + point(px(0.), px(10.));
        assert!(shaped.bounds.contains(&at));
        at
    });
    cx.simulate_click(at, Modifiers::default());
    editor.read_with(cx, |editor, _| assert_eq!(editor.cursor(), target));
}

#[ev_gui::test]
fn footer_keeps_command_feedback_and_unicode_position(cx: &mut TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("a😀e\u{301}".into(), 1, cx));
    editor.update(cx, |editor, cx| {
        editor.move_to(editor.text().len(), cx);
        assert_eq!(editor.position_label(), "Ln 1, Col 4");
        editor.sync_command(":", cx);
        assert_eq!(editor.buffer.status(), ":");
    });
    cx.run_until_parked();
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.footer.size.height, footer::HEIGHT);
    });
}

#[ev_gui::test]
fn narrow_footer_labels_do_not_overlap(cx: &mut TestAppContext) {
    let text = format!("{}{}", "x\n".repeat(99_999), "a".repeat(10_000));
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(text, 100_000, cx));
    editor.update(cx, |editor, cx| {
        editor.move_to(editor.text().len() - 1, cx);
        editor.sync_command("ctrl-v", cx);
        editor.saved("original".into(), cx);
        assert_eq!(editor.mode(), "VISUAL BLOCK");
        assert_eq!(editor.position_label(), "Ln 100000, Col 10000");
    });
    for width in [420., 280., 220., 60.] {
        cx.simulate_resize(size(px(width), px(300.)));
        cx.run_until_parked();
        editor.read_with(cx, |editor, _| {
            assert_eq!(editor.footer.size.width, px(width));
        });
    }
}

#[test]
fn footer_halves_stay_apart_and_inside() {
    // mode and feedback on the left, modified and position on the right.
    let (left, right) = (px(150.), px(190.));
    for width in [1000., 420., 280., 220., 60., 0.] {
        let width = px(width);
        let [(lx, lw), (rx, rw)] = footer::place(width, left, right);
        assert!(lx >= px(0.) && lw >= px(0.) && rw >= px(0.));
        assert!(rx + rw <= width.max(px(24.)) - px(12.));
        if lw > px(0.) {
            assert!(lx + lw < rx, "{width:?}: halves overlap");
        }
    }
    // the position keeps its room first; the mode gives way.
    assert_eq!(
        footer::place(px(220.), left, right)[1].1,
        right.min(px(196.))
    );
    assert_eq!(
        footer::place(px(1000.), left, right),
        [(px(12.), left), (px(1000.) - px(12.) - right, right)]
    );
}

#[ev_gui::test]
fn current_row_paints_below_selection_and_ime_underlines(cx: &mut TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("hello\nworld".into(), 1, cx));
    for appearance in [
        ev_gui::WindowAppearance::Light,
        ev_gui::WindowAppearance::Dark,
    ] {
        cx.update(|window, cx| {
            theme::set_appearance(appearance);
            editor.update(cx, |editor, _| {
                editor.selected = 0..2;
                editor.marked = Some(0..2);
            });
            let mut element = FileEditorElement {
                editor: editor.clone(),
            };
            let mut painted = element.prepaint(
                None,
                Bounds::new(point(px(0.), px(0.)), size(px(400.), px(100.))),
                &mut (),
                window,
                cx,
            );
            let quads: Vec<_> = painted.underlays().collect();
            assert_eq!(quads.len(), 3);
            assert_eq!(quads[0].bounds.size.width, px(400.) - GUTTER);
            assert_eq!(
                quads[0].background,
                ev_gui::Background::from(ev_gui::Hsla::from(theme::hover()).opacity(0.45))
            );
            assert_eq!(
                quads[1].background,
                ev_gui::Background::from(ev_gui::Hsla::from(theme::link()).opacity(0.25))
            );
            assert_eq!(quads[2].bounds.size.height, px(1.));
        });
    }
}
