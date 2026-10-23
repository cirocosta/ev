use super::{Block, Inline, inline, parse};

#[test]
fn inline_ownership_preserves_paragraph_and_literal_fallbacks() {
    for source in [
        "",
        "plain text",
        "界 **bold** and *italic* with `code` and [safe](https://example.test)",
        "[unsafe](javascript:alert) <script>ignored</script>",
        "first\n\nsecond",
        "- first\n- second",
        "# Heading",
        "```rust\nlet x = 42;\n```",
    ] {
        let expected = match parse(source).as_slice() {
            [Block::Paragraph(text)] => text.clone(),
            _ => Inline {
                text: source.to_string().into(),
                ..Inline::default()
            },
        };
        assert_eq!(inline(source), expected, "{source:?}");
    }
}
