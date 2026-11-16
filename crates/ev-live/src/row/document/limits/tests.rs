use super::*;

#[test]
fn image_blocks_split_paragraphs_but_cells_and_headings_keep_only_alt_text() {
    let source = format!(
        "{} ![alt](image.png) {}",
        "x".repeat(9000),
        "y".repeat(9000)
    );
    assert!(check(&source, Limits::default()).is_ok());
    let url = "x".repeat(17 * 1024);
    for source in [
        format!("# ![alt]({url})"),
        format!("| head |\n| --- |\n| ![alt]({url}) |\n"),
    ] {
        assert!(check(&source, Limits::default()).is_ok());
    }
}

#[test]
fn document_limits_precede_parsing_and_do_not_skip_large_metadata() {
    for (source, reason) in [
        ("x".repeat(256 * 1024 + 1), "document exceeds 256 KiB"),
        ("x\n".repeat(4001), "document exceeds 4000 lines"),
        (
            format!("{}x", ">".repeat(33)),
            "nesting exceeds preview limits",
        ),
        (
            format!("---\nkey: {}\n---\n", "x".repeat(256 * 1024)),
            "document exceeds 256 KiB",
        ),
    ] {
        assert_eq!(
            check(&source, Limits::default()).err().as_deref(),
            Some(reason)
        );
    }
}

#[test]
fn containers_keep_nested_totals_and_code_excludes_its_closing_newline() {
    let limits = Limits::default();
    for bytes in [16 * 1024 - 1, 16 * 1024, 16 * 1024 + 1] {
        let source = format!("```text\n{}\n```", "x".repeat(bytes));
        assert_eq!(check(&source, limits).is_ok(), bytes <= 16 * 1024);
        let list = format!("- ```text\n  {}\n  ```", "x".repeat(bytes));
        assert_eq!(check(&list, limits).is_ok(), bytes < 16 * 1024);
    }
    let quote = format!(
        "> ```text\n> {}\n> ```\n>\n> ```text\n> {}\n> ```",
        "x".repeat(8192),
        "x".repeat(8192)
    );
    assert!(check(&quote, limits).is_ok());
    assert_eq!(
        check(&format!("{quote}\n>\n> ---"), limits)
            .err()
            .as_deref(),
        Some(COMPLEX)
    );
    assert!(check(&"- item\n".repeat(128), limits).is_ok());
    let table = format!("| head |\n| --- |\n{}", "| value |\n".repeat(128));
    assert!(check(&table, limits).is_ok());
}

#[test]
fn spans_count_toward_container_complexity() {
    assert!(check(&"**x** ".repeat(900), Limits::default()).is_ok());
    assert_eq!(
        check(&"**x** ".repeat(1000), Limits::default())
            .err()
            .as_deref(),
        Some(COMPLEX)
    );
}

#[test]
fn diagram_excerpts_keep_unicode_whole_and_at_most_128_lines() {
    assert_eq!(
        diagram_source(&format!("{}é suffix", "x".repeat(8191))).len(),
        8191
    );
    assert_eq!(diagram_source(&"line\n".repeat(200)).lines().count(), 128);
}
