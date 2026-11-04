use super::*;
use crate::bench::{Timer, headless};
use std::hint::black_box;

#[ev_gui::test]
#[ignore = "manual headless performance comparison"]
fn bench_workload_editor_navigation(cx: &mut ev_gui::TestAppContext) {
    use ev_gui::AppContext as _;
    for (name, text) in [
        ("small", "abc".to_owned()),
        ("ascii", "plain words ".repeat(16384)),
        ("unicode", "e\u{301}👩\u{200d}👩🇺🇸\u{600}a\r\n".repeat(8192)),
        ("regional", "🇺".repeat(8192)),
        ("combining", format!("a{}", "\u{301}".repeat(8192))),
    ] {
        let offset = text
            .char_indices()
            .nth(text.chars().count() * 3 / 4)
            .unwrap()
            .0;
        let bytes = text.len();
        let editor = cx.new(|cx| {
            let mut editor = Editor::new("", cx);
            editor.text = text;
            editor
        });
        editor.read_with(cx, |editor, _| {
            headless::measure(&format!("editor.navigation.{name}"), bytes, || {
                let timer = Timer::start();
                for _ in 0..32 {
                    black_box(editor.previous_boundary(black_box(offset)));
                    black_box(editor.next_boundary(black_box(offset)));
                }
                (timer.stop(), 32)
            });
            headless::measure(&format!("editor.utf16_range.{name}"), bytes, || {
                let range = offset..editor.text.len();
                let timer = Timer::start();
                for _ in 0..32 {
                    black_box(editor.range_to_utf16(black_box(&range)));
                    black_box(editor.range_from_utf16(black_box(&(offset..bytes))));
                }
                (timer.stop(), 32)
            });
        });
    }
}

#[ev_gui::test]
#[ignore = "manual headless performance comparison"]
fn bench_workload_editor_hit_test(cx: &mut ev_gui::TestAppContext) {
    for (name, text) in [
        ("small", "abc".to_owned()),
        ("wrapped", "long text 😀 ".repeat(1024)),
    ] {
        let bytes = text.len();
        let (editor, cx) = cx.add_window_view(|_, cx| {
            let mut editor = Editor::new("", cx);
            editor.text = text;
            editor
        });
        cx.update(|window, cx| {
            let prepared = EditorElement {
                editor: editor.clone(),
            }
            .prepare(window, cx);
            let lines = shape(
                window,
                &prepared.text,
                &prepared.runs,
                prepared.font_size,
                Some(px(300.)),
            );
            let mut top = px(0.);
            let mut start = 0;
            let line_height = px(20.);
            let lines = lines
                .into_iter()
                .map(|line| {
                    let at = (start, top, line.clone());
                    start += line.len() + 1;
                    top += line.size(line_height).height;
                    at
                })
                .collect();
            let shaped = Shaped {
                revision: 0,
                bounds: Bounds::new(point(px(0.), px(0.)), size(px(300.), top)),
                line_height,
                lines,
            };
            assert!(!shaped.lines.is_empty());
            if name == "wrapped" {
                assert!(shaped.lines[0].2.wrap_boundaries().len() > 4);
            }
            headless::measure(&format!("editor.hit_test.{name}"), bytes, || {
                let timer = Timer::start();
                for _ in 0..32 {
                    black_box(shaped.position(black_box(bytes / 2)));
                    black_box(shaped.index(black_box(point(px(120.), px(360.)))));
                }
                (timer.stop(), 32)
            });
        });
    }
}
