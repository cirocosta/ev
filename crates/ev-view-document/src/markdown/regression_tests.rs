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

fn collected_code_spans(source: &str) -> Inline {
    use pulldown_cmark::{Event, Options, Parser};

    let spans: Vec<_> = Parser::new_ext(source, Options::empty())
        .into_offset_iter()
        .filter_map(|(event, range)| match event {
            Event::Code(code) => Some((range, code.into_string())),
            _ => None,
        })
        .collect();
    let mut text = String::with_capacity(source.len());
    let mut cursor = 0;
    let mut styled = Vec::with_capacity(spans.len());
    for (range, code) in spans {
        if range.start < cursor {
            continue;
        }
        text.push_str(&source[cursor..range.start]);
        let start = text.len();
        text.push_str(&code);
        styled.push((start..text.len(), super::Span::Code));
        cursor = range.end;
    }
    text.push_str(&source[cursor..]);
    Inline {
        text: text.into(),
        spans: styled,
        links: Vec::new(),
    }
}

#[test]
fn streamed_code_spans_match_collected_events() {
    for source in [
        "",
        "plain text",
        "界 `code` and ``a ` tick``",
        "\\`escaped\\` and `unclosed",
        "**bold** [label](javascript:alert) <script>text</script> `literal`",
        "a ` split\n line ` and `  `",
        "```rust\nlet x = 42;\n```",
    ] {
        assert_eq!(
            super::code_spans(source),
            collected_code_spans(source),
            "{source:?}"
        );
    }
    let alphabet = [
        "a", "界", "e\u{301}", "`", "\\", "\n", " ", "*", "<", ">", "[", "]",
    ];
    let mut state = 23usize;
    for _ in 0..500 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let count = state % 80;
        let mut source = String::new();
        for _ in 0..count {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            source.push_str(alphabet[state % alphabet.len()]);
        }
        assert_eq!(
            super::code_spans(&source),
            collected_code_spans(&source),
            "{source:?}"
        );
    }
}

#[test]
fn document_html_table_json_and_adjacent_image_are_native_blocks() {
    let source = "<table><thead><tr><th>Explicit Food Profile</th><th>Recipe attribute source data</th></tr></thead><tbody><tr><td><pre><code>{\n  &quot;é&quot;: <strong>bold value</strong>\n}</code></pre></td><td>one &amp;lt; two<br>three</td></tr></tbody></table><img src='synthetic.png' width='100'>";
    let blocks = super::parse_document(source);
    assert!(
        matches!(
            blocks.as_slice(),
            [super::Block::Table { .. }, super::Block::Image { .. }]
        ),
        "{blocks:?}"
    );
    let super::Block::Table { head, rows, .. } = &blocks[0] else {
        unreachable!()
    };
    assert_eq!(head[0].text, "Explicit Food Profile");
    assert_eq!(rows[0][0].text, "{\n  \"é\": bold value\n}");
    assert_eq!(rows[0][1].text, "one &lt; two\nthree");
    for cell in head.iter().chain(rows.iter().flatten()) {
        for (range, _) in &cell.spans {
            assert!(cell.text.get(range.clone()).is_some());
        }
    }
    let cell = &rows[0][0];
    let at = cell.text.find("bold").unwrap();
    for style in [super::Span::Strong, super::Span::Code] {
        assert!(
            cell.spans
                .iter()
                .any(|(range, span)| *span == style && range.contains(&at))
        );
    }
    assert!(!matches!(
        super::parse(source).first(),
        Some(super::Block::Table { .. })
    ));
}
