use super::*;
use crate::file_editor::display_segment;
use crate::file_editor::syntax::Kind;
use ev_gui::EntityInputHandler as _;

#[ev_gui::test]
fn long_file_lines_continue_on_screen_rows_without_changing_bytes(cx: &mut ev_gui::TestAppContext) {
    let text = "abcdef".repeat(100);
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(text.clone(), 1, cx));
    cx.run_until_parked();
    editor.read_with(cx, |editor, _| {
        let shaped = editor.shaped.as_ref().unwrap();
        assert!(shaped.lines.len() > 1, "a long logical line must wrap");
        assert_eq!(editor.text(), text);
        assert!(!editor.dirty());
        let second = &shaped.lines[1];
        assert_eq!(shaped.position(second.start), point(px(0.), second.top));
        assert_eq!(shaped.index(point(px(0.), second.top)), second.start);
    });
}

#[test]
fn minified_json_spans_scale_with_display_not_line_length() {
    let start = 37;
    for tokens in [20_000, 80_000] {
        let source = format!("[{}0]", "0,".repeat(tokens));
        let spans: Vec<_> = (0..=tokens)
            .map(|i| Span {
                range: start + 1 + i * 2..start + 2 + i * 2,
                kind: Kind::Number,
            })
            .collect();
        for skip in [0, 10_000, source.len()] {
            let (display, map) = display_segment(&source, skip);
            let actual: Vec<_> = line_spans(&spans, start, &map).collect();
            assert!(
                actual.len() <= 128,
                "{} spans for {} display bytes",
                actual.len(),
                display.len()
            );
            let visible = map.first().unwrap().0..map.last().unwrap().0;
            let expected: Vec<_> = spans
                .iter()
                .filter_map(|span| {
                    let range = (span.range.start - start).max(visible.start)
                        ..(span.range.end - start).min(visible.end);
                    (range.start < range.end).then_some(Span {
                        range,
                        kind: span.kind,
                    })
                })
                .collect();
            assert_eq!(actual, expected);
        }
    }
}

#[test]
fn clipped_spans_keep_row_offsets_across_tabs_and_unicode() {
    let source = "a\t😀e\u{301} tail";
    let start = 100;
    let spans = [Span {
        range: start..start + source.len(),
        kind: Kind::String,
    }];
    let (_, map) = display_segment(source, 2);
    assert_eq!(
        line_spans(&spans, start, &map).collect::<Vec<_>>(),
        vec![Span {
            range: 2..source.len(),
            kind: Kind::String,
        }]
    );
    assert_eq!(line_spans(&spans, start, &[(3, 0)]).count(), 0);
}

#[ev_gui::test]
fn cached_rows_ignore_offscreen_colors_and_reuse_maps(cx: &mut ev_gui::TestAppContext) {
    let (_, cx) =
        cx.add_window_view(|_, cx| crate::file_editor::FileEditor::new(String::new(), 1, cx));
    cx.update(|window, _| {
        let mut rows = Rows::default();
        rows.prepare(&TextStyle::default(), 0..1, window);
        let source = "x".repeat(512);
        let spans = [Span {
            range: 300..400,
            kind: Kind::String,
        }];
        let (_, first) = rows
            .shape_fragment(&source[..256], (0, 0), 0, 0, &spans, window)
            .unwrap();
        assert_eq!(rows.entries[&(0, 0)].spans, vec![]);
        let (_, second) = rows
            .shape_fragment(&source[..256], (0, 0), 0, 0, &[], window)
            .unwrap();
        assert!(Rc::ptr_eq(&first, &second));
        let changed = [Span {
            range: 0..10,
            kind: Kind::Number,
        }];
        let (_, third) = rows
            .shape_fragment(&source[..256], (0, 0), 0, 0, &changed, window)
            .unwrap();
        assert!(!Rc::ptr_eq(&second, &third));
    });
}

#[ev_gui::test]
fn typing_reshapes_only_the_edited_row(cx: &mut ev_gui::TestAppContext) {
    let text = (0..12).map(|i| format!("line {i} ")).collect::<Vec<_>>();
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(text.join("\n"), 1, cx));
    cx.update(|window, cx| {
        let before = viewport(&editor, 200., 300., window, cx).shaped.unwrap();
        editor.update(cx, |e, cx| {
            e.replace_text_in_range(Some(2..2), "x", window, cx);
        });
        let after = viewport(&editor, 200., 300., window, cx).shaped.unwrap();
        assert_eq!(after.lines.len(), before.lines.len());
        assert!(!Rc::ptr_eq(&before.lines[0].map, &after.lines[0].map));
        for (before, after) in before.lines.iter().zip(&after.lines).skip(1) {
            assert_eq!(after.start, before.start + 1);
            assert!(Rc::ptr_eq(&before.map, &after.map), "row {}", after.row);
        }
    });
}

fn viewport(
    editor: &ev_gui::Entity<FileEditor>,
    width: f32,
    height: f32,
    window: &mut Window,
    cx: &mut ev_gui::App,
) -> super::super::Painted {
    use ev_gui::Element as _;
    let painted = super::super::FileEditorElement {
        editor: editor.clone(),
    }
    .prepaint(
        None,
        Bounds::new(
            point(px(0.), px(0.)),
            size(super::super::GUTTER + px(width), px(height)),
        ),
        &mut (),
        window,
        cx,
    );
    editor.update(cx, |e, _| e.shaped = painted.shaped.clone());
    painted
}

#[ev_gui::test]
fn wrapped_unicode_tabs_and_selection_round_trip_original_bytes(cx: &mut ev_gui::TestAppContext) {
    let text = "abc\t😀e\u{301}界\txyz ".repeat(8);
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(text.clone(), 1, cx));
    cx.update(|window, cx| {
        let painted = viewport(&editor, 100., 3000., window, cx);
        let shaped = painted.shaped.unwrap();
        assert!(shaped.lines.len() > 3);
        for (offset, _) in super::super::graphemes::graphemes(&text) {
            let at = shaped.position(offset);
            assert_eq!(shaped.index(at), offset, "byte {offset}");
            assert!(at.x + px(8.) <= shaped.bounds.size.width);
        }
        for line in &shaped.lines {
            assert_eq!(line.row, 0);
            assert_eq!(line.continuation, line.start > 0);
            assert!(line.layout.unwrapped_layout.width <= shaped.bounds.size.width - px(8.));
            let column = super::super::graphemes::graphemes(&text[..line.start])
                .fold(0, |col, (_, g)| {
                    col + super::super::Buffer::column_width(g, col)
                });
            let end = line.start + line.map.last().unwrap().0;
            let (display, _) = display_fragment(&text[line.start..end], column, usize::MAX);
            assert_eq!(
                line.layout.len(),
                display.len(),
                "tab context at {}",
                line.start
            );
        }
        let boundary = shaped.lines[1].start;
        let cover = shaped.cover(&(boundary - 1..boundary + 1));
        assert_eq!(cover.len(), 2);
        assert_eq!(cover[0].right(), shaped.bounds.size.width);
        assert_eq!(cover[1].left(), px(0.));
    });
}

#[ev_gui::test]
fn wheel_and_ctrl_e_traverse_continuations_without_horizontal_access(
    cx: &mut ev_gui::TestAppContext,
) {
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("x".repeat(2000), 1, cx));
    cx.update(|window, cx| {
        let initial = viewport(&editor, 100., 100., window, cx).shaped.unwrap();
        let third = initial.lines[2].start;
        let delta = initial.line_height * 2. + px(7.);
        editor.update(cx, |e, cx| {
            e.move_to(0, cx);
            e.scroll(
                ev_gui::ScrollDelta::Pixels(point(px(-400.), -delta)),
                window,
                cx,
            );
        });
        let scrolled = viewport(&editor, 100., 100., window, cx);
        assert!(
            scrolled.cursor.is_none(),
            "cursor is above the visible continuation"
        );
        let shaped = scrolled.shaped.unwrap();
        assert_eq!(shaped.lines[0].start, third);
        assert_eq!(shaped.lines[0].top, px(-7.));
        editor.update(cx, |e, cx| {
            e.scroll(
                ev_gui::ScrollDelta::Pixels(point(px(0.), delta)),
                window,
                cx,
            );
        });
        let back = viewport(&editor, 100., 100., window, cx).shaped.unwrap();
        assert_eq!((back.lines[0].start, back.lines[0].top), (0, px(0.)));
        editor.update(cx, |e, cx| {
            e.scroll_down(&super::super::ScrollDown, window, cx);
        });
        let down = viewport(&editor, 100., 100., window, cx).shaped.unwrap();
        assert_eq!(down.lines[0].start, initial.lines[1].start);
        assert_eq!(editor.read(cx).cursor(), down.lines[0].start);
        assert!(!editor.read(cx).dirty());
    });
}

#[ev_gui::test]
fn long_line_end_reveal_resize_and_edits_keep_the_caret_visible(cx: &mut ev_gui::TestAppContext) {
    let text = "a\t😀e\u{301}".repeat(2000);
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new(text.clone(), 1, cx));
    cx.update(|window, cx| {
        viewport(&editor, 120., 100., window, cx);
        editor.update(cx, |e, cx| {
            e.buffer.insert = true;
            e.move_to(e.text().len(), cx);
        });
        for width in [120., 240., 60.] {
            let painted = viewport(&editor, width, 100., window, cx);
            let shaped = painted.shaped.unwrap();
            let cursor = editor.read(cx).cursor();
            assert!(shaped.contains(cursor));
            let at = shaped.position(cursor);
            assert!(at.y >= px(0.) && at.y + shaped.line_height <= px(100.));
            assert!(at.x + px(1.5) <= px(width));
        }
        assert_eq!(editor.read(cx).text(), text);
        assert!(!editor.read(cx).dirty());
        editor.update(cx, |e, cx| {
            e.replace_text_in_range(Some(0..text.len()), "short", window, cx);
        });
        let shaped = viewport(&editor, 60., 100., window, cx).shaped.unwrap();
        assert!(shaped.contains(editor.read(cx).cursor()));
        assert_eq!(editor.read(cx).first_line, 0);
        assert_eq!(editor.read(cx).offset, px(0.));
    });
}

#[ev_gui::test]
fn width_reflow_keeps_an_intentionally_scrolled_source_anchor(cx: &mut ev_gui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("x".repeat(4000), 1, cx));
    cx.update(|window, cx| {
        let initial = viewport(&editor, 100., 100., window, cx).shaped.unwrap();
        let delta = initial.line_height * 7. + px(7.);
        editor.update(cx, |e, cx| {
            e.scroll(
                ev_gui::ScrollDelta::Pixels(point(px(0.), -delta)),
                window,
                cx,
            );
        });
        let before = viewport(&editor, 100., 100., window, cx).shaped.unwrap();
        let anchor = before.lines[0].start;
        let after = viewport(&editor, 200., 100., window, cx).shaped.unwrap();
        assert!(after.lines[0].start <= anchor && anchor < after.lines[0].next);
        assert_eq!(after.lines[0].top, px(-7.));
        assert!(!after.contains(0));
    });
}

#[ev_gui::test]
fn a_wide_viewport_does_not_wrap_at_the_measurement_batch_limit(cx: &mut ev_gui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("x".repeat(1000), 1, cx));
    cx.update(|window, cx| {
        let shaped = viewport(&editor, 4000., 200., window, cx).shaped.unwrap();
        assert!(shaped.lines[0].map.len() > 257);
        assert!(shaped.lines[1].start > 256);
        assert!(shaped.contains(1000));
    });
}

#[ev_gui::test]
fn logical_arrow_motion_does_not_use_a_continuations_local_x(cx: &mut ev_gui::TestAppContext) {
    let line = "abcdef".repeat(80);
    let (editor, cx) =
        cx.add_window_view(|_, cx| FileEditor::new(format!("{line}\n{line}"), 1, cx));
    cx.update(|window, cx| {
        let shaped = viewport(&editor, 100., 2000., window, cx).shaped.unwrap();
        editor.update(cx, |e, cx| {
            e.shaped = Some(shaped);
            e.move_to(90, cx);
            e.step_row(true, false, cx);
            assert_eq!(e.cursor(), line.len() + 1 + 90);
            e.step_row(false, false, cx);
            assert_eq!(e.cursor(), 90);
        });
    });
}

#[ev_gui::test]
fn replacing_a_buffer_at_the_same_revision_discards_wrap_breaks(cx: &mut ev_gui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("x".repeat(1000), 1, cx));
    cx.update(|window, cx| {
        viewport(&editor, 100., 200., window, cx);
        for text in ["😀", "short\nnext", ""] {
            editor.update(cx, |e, cx| e.replace(text.into(), 1, cx));
            let shaped = viewport(&editor, 100., 200., window, cx).shaped.unwrap();
            assert!(shaped.contains(editor.read(cx).cursor()));
            assert_eq!(shaped.lines.len(), text.lines().count().max(1));
        }
    });
}

#[ev_gui::test]
fn marked_text_crosses_wraps_with_utf16_bounds_and_underlines(cx: &mut ev_gui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("prefix tail".into(), 1, cx));
    cx.update(|window, cx| {
        viewport(&editor, 100., 500., window, cx);
        let marked = "😀e\u{301} ".repeat(5);
        editor.update(cx, |e, cx| {
            e.buffer.insert = true;
            e.move_to(7, cx);
            e.replace_and_mark_text_in_range(None, &marked, None, window, cx);
        });
        let painted = viewport(&editor, 100., 500., window, cx);
        let shaped = painted.shaped.unwrap();
        let range = 7..7 + marked.len();
        let cover = shaped.cover(&range);
        assert!(cover.len() >= 3);
        assert_eq!(
            painted.selection.len(),
            cover.len(),
            "one underline per continuation"
        );
        editor.update(cx, |e, cx| {
            assert_eq!(e.marked, Some(range.clone()));
            let utf16 = super::super::byte_to_utf16(e.text(), range.start)
                ..super::super::byte_to_utf16(e.text(), range.end);
            let bounds = e
                .bounds_for_range(utf16, Bounds::default(), window, cx)
                .unwrap();
            assert_eq!(
                bounds.top(),
                shaped.bounds.top() + shaped.position(range.start).y
            );
            assert_eq!(bounds.right(), shaped.bounds.right());
            e.unmark_text(window, cx);
            assert!(e.marked.is_none());
        });
    });
}

#[ev_gui::test]
fn cancelling_search_restores_a_partly_scrolled_continuation(cx: &mut ev_gui::TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| FileEditor::new("x".repeat(2000), 1, cx));
    cx.update(|window, cx| {
        let first = viewport(&editor, 100., 120., window, cx).shaped.unwrap();
        editor.update(cx, |e, cx| {
            e.scroll(
                ev_gui::ScrollDelta::Pixels(point(px(0.), -first.line_height * 5. - px(7.))),
                window,
                cx,
            );
        });
        let before = viewport(&editor, 100., 120., window, cx).shaped.unwrap();
        editor.update(cx, |e, cx| {
            e.sync_command("/", cx);
            e.move_to(1900, cx);
        });
        let preview = viewport(&editor, 100., 120., window, cx).shaped.unwrap();
        assert!(preview.contains(1900));
        editor.update(cx, |e, cx| e.finish_search(true, cx));
        let after = viewport(&editor, 100., 120., window, cx).shaped.unwrap();
        assert_eq!(
            (after.lines[0].start, after.lines[0].top),
            (before.lines[0].start, before.lines[0].top)
        );
        assert_eq!(editor.read(cx).cursor(), 0);
        assert!(!after.contains(0));
    });
}
