//! Preview policy must apply to the blocks that actually reach paint.

use ev_live::RowBody;
use ev_live::row::document::{Limits, Piece, derive_with_limits};
use ev_live::row::model::{BlockKind, SpanStyle};

#[test]
fn markdown_details_show_a_title_and_their_contents() {
    let source =
        "<details>\n<summary>Full<br>log</summary>\n\nThe test body.\n\n</details>\n\nAfter.\n";
    let doc = derive_with_limits(source, Limits::default()).expect("Markdown preview");
    let blocks: Vec<_> = doc
        .rows
        .iter()
        .map(|row| match &*row.body {
            RowBody::Text(block) => block,
            other => panic!("unexpected preview row: {other:?}"),
        })
        .collect();
    let text: Vec<_> = blocks.iter().map(|block| &*block.text).collect();
    assert_eq!(text, ["Full log", "The test body.", "After."]);
    assert!(blocks[0].spans[0].style.has(SpanStyle::BOLD));
}

#[test]
fn malformed_front_matter_keeps_fences_and_links_as_literal_yaml() {
    let front = "- invalid\n```\n```mermaid\nflowchart LR\nA-->B\n```\n[link](https://example.com)\n[jump](javascript:alert)\n";
    let source = format!("---\n{front}---\n\nBody.\n");
    let doc = derive_with_limits(
        &source,
        Limits {
            max_mermaid_diagrams: 0,
            ..Limits::default()
        },
    )
    .expect("metadata is literal source");
    let rows: Vec<_> = doc.rows.iter().collect();
    let RowBody::Text(block) = &*rows[0].body else {
        panic!("text")
    };
    assert!(matches!(&block.kind, BlockKind::Code { lang, .. } if &**lang == "yaml"));
    assert_eq!(&*block.text, front.trim_end());
    assert!(
        block.spans.is_empty(),
        "literal metadata has no active links"
    );
    assert_eq!(rows.len(), 2, "one literal metadata block, then the body");
    assert!(!rows.iter().any(|row| matches!(&*row.body, RowBody::Text(block) if matches!(block.kind, BlockKind::Diagram { .. }))));
}

#[test]
fn malformed_front_matter_source_is_bounded_without_losing_the_body() {
    let source = format!(
        "---\n- invalid\n```\n```text\n{}\n```\n---\n\nBody.\n",
        "é".repeat(10_000)
    );
    let doc = derive_with_limits(&source, Limits::default()).expect("bounded literal metadata");
    let mut bytes = 0;
    let mut body = false;
    for row in &doc.rows {
        let RowBody::Text(block) = &*row.body else {
            panic!("text")
        };
        match &block.kind {
            BlockKind::Code { lang, .. } => {
                assert_eq!(&**lang, "yaml");
                assert!(block.spans.is_empty());
                assert!(block.text.lines().count() <= 40);
                bytes += block.text.len();
            }
            BlockKind::Paragraph => body |= &*block.text == "Body.",
            other => panic!("unexpected metadata block {other:?}"),
        }
    }
    assert!(bytes <= 8192);
    assert!(body);
    assert!(doc.pieces.iter().any(|p| matches!(p, Piece::Notice(text) if &**text == "Source excerpt. Use Edit for the complete frontmatter.")));
}

#[test]
fn large_valid_front_matter_keeps_bounded_source_and_the_body() {
    let source = format!("---\nsummary: {}\n---\n\nBody.\n", "é".repeat(200_000));
    let doc = derive_with_limits(&source, Limits::default()).expect("bounded metadata");
    assert!(!doc.pieces.iter().any(|p| matches!(p, Piece::Field(_))));
    assert!(
        doc.pieces
            .iter()
            .any(|p| matches!(p, Piece::Notice(text) if text.contains("Source excerpt")))
    );
    let mut bytes = 0;
    let mut body = false;
    for row in &doc.rows {
        if let RowBody::Text(block) = &*row.body {
            match block.kind {
                BlockKind::Code { .. } => bytes += block.text.len(),
                BlockKind::Paragraph => body |= &*block.text == "Body.",
                _ => {}
            }
        }
    }
    assert!(bytes > 0 && bytes <= 8192);
    assert!(body);
}

#[test]
fn large_documents_keep_monotonic_line_mapping_when_images_multiply_rows() {
    let source = "![x](a) ![x](a) ![x](a) ![x](a)\n".repeat(40_000);
    let doc = derive_with_limits(&source, Limits::default()).expect("40,000 source lines fit");
    assert!(doc.lines.len() >= 160_000);
    assert!(doc.lines.is_sorted());
    assert_eq!(doc.lines.first(), Some(&0));
    assert_eq!(doc.lines.last(), Some(&39_999));
}

#[test]
fn mixed_case_mermaid_uses_the_same_count_and_source_budgets() {
    for lang in ["MERMAID", "MeRmAiD"] {
        let small = derive_with_limits(
            &format!("```{lang}\nflowchart LR\nA-->B\n```"),
            Limits::default(),
        )
        .expect("accepted diagram");
        assert!(small.rows.iter().any(|row| matches!(&*row.body, RowBody::Text(block) if matches!(block.kind, BlockKind::Diagram { .. }))));
        let source = format!("```{lang}\n{}\n```\n\nBody.\n", "x".repeat(20 * 1024));
        let doc = derive_with_limits(&source, Limits::default()).expect("diagram source fallback");
        let mut bytes = 0;
        for row in &doc.rows {
            if let RowBody::Text(block) = &*row.body {
                if matches!(block.kind, BlockKind::Code { .. }) {
                    bytes += block.text.len();
                }
                assert!(!matches!(block.kind, BlockKind::Diagram { .. }));
            }
        }
        assert!(bytes > 0 && bytes <= 8192, "{lang}: {bytes} source bytes");
        assert!(
            doc.pieces
                .iter()
                .any(|p| matches!(p, Piece::Notice(text) if text.contains("showing source")))
        );
        assert_eq!(
            derive_with_limits(
                &source,
                Limits {
                    max_mermaid_diagrams: 0,
                    ..Limits::default()
                }
            )
            .err()
            .as_deref(),
            Some("more than 0 Mermaid diagrams")
        );
    }
}
