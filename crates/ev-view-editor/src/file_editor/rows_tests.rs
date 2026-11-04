use super::*;
use crate::file_editor::syntax::Kind;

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
        rows.prepare(&TextStyle::default(), 0, 0..1, window);
        let source = "x".repeat(512);
        let spans = [Span {
            range: 300..400,
            kind: Kind::String,
        }];
        let (_, first) = rows.shape(0, &source, 0, &spans, window).unwrap();
        assert_eq!(rows.entries[&0].spans, vec![]);
        let (_, second) = rows.shape(0, &source, 0, &[], window).unwrap();
        assert!(Rc::ptr_eq(&first, &second));
        let changed = [Span {
            range: 0..10,
            kind: Kind::Number,
        }];
        let (_, third) = rows.shape(0, &source, 0, &changed, window).unwrap();
        assert!(!Rc::ptr_eq(&second, &third));
    });
}
