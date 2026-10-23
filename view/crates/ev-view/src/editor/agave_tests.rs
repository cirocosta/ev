use super::*;

#[gpui::test]
fn navigation_matches_complete_grapheme_boundaries(cx: &mut gpui::TestAppContext) {
    use gpui::AppContext as _;
    for text in [
        "",
        "abc\r\n",
        "e\u{301}a",
        "🇺🇸🇫🇷🇩",
        "👩\u{200d}👩\u{200d}👧",
        "\u{600}a\u{301}b",
        "क्षि",
        "\r\n\r\r\n",
    ] {
        cx.new(|cx| {
            let mut editor = Editor::new("", cx);
            editor.text = text.into();
            let boundaries: Vec<_> = text.grapheme_indices(true).map(|(i, _)| i).collect();
            for offset in 0..=text.len() + 1 {
                assert_eq!(
                    editor.previous_boundary(offset),
                    boundaries
                        .iter()
                        .rev()
                        .find(|&&i| i < offset)
                        .copied()
                        .unwrap_or(0),
                    "previous {text:?}/{offset}"
                );
                assert_eq!(
                    editor.next_boundary(offset),
                    boundaries
                        .iter()
                        .find(|&&i| i > offset)
                        .copied()
                        .unwrap_or(text.len()),
                    "next {text:?}/{offset}"
                );
            }
            for start in text.char_indices().map(|(i, _)| i).chain([text.len()]) {
                for end in text.char_indices().map(|(i, _)| i).chain([text.len()]) {
                    let expected = editor.offset_to_utf16(start)..editor.offset_to_utf16(end);
                    assert_eq!(editor.range_to_utf16(&(start..end)), expected);
                }
            }
            for start in 0..=text.encode_utf16().count() + 2 {
                for end in 0..=text.encode_utf16().count() + 2 {
                    let expected = utf16_to_byte(text, start)..utf16_to_byte(text, end);
                    assert_eq!(editor.range_from_utf16(&(start..end)), expected);
                }
            }
            editor
        });
    }
}
