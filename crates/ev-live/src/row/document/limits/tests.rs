use super::*;

fn check(source: &str, limits: Limits) -> Result<(), String> {
    super::check(source, limits, Budget::FILE)
}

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
        ("x".repeat(2560 * 1024 + 1), "document exceeds 2.5 MiB"),
        ("x\n".repeat(40_001), "document exceeds 40000 lines"),
        (
            format!("{}x", ">".repeat(33)),
            "nesting exceeds preview limits",
        ),
        (
            format!("---\nkey: {}\n---\n", "x".repeat(2560 * 1024)),
            "document exceeds 2.5 MiB",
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
        assert_eq!(check(&list, limits).is_ok(), bytes <= 16 * 1024);
    }
    let fence = format!("> ```text\n> {}\n> ```\n>\n", "x".repeat(16 * 1024));
    let quote = fence.repeat(10);
    assert!(check(&quote, limits).is_ok());
    assert_eq!(
        check(&format!("{quote}> x"), limits).err().as_deref(),
        Some(COMPLEX)
    );

    assert!(check(&"- item\n".repeat(1280), limits).is_ok());
    let table = format!(
        "|{}\n|{}\n{}",
        " name |".repeat(16),
        " --- |".repeat(16),
        "| value |\n".repeat(1280)
    );
    assert!(check(&table, limits).is_ok());
    for row in [
        format!("- {}", "x".repeat(16 * 1024 + 1)),
        format!("| head |\n| --- |\n| {} |", "x".repeat(16 * 1024 + 1)),
    ] {
        assert_eq!(check(&row, limits).err().as_deref(), Some(COMPLEX));
    }
}

#[test]
fn standalone_review_bodies_keep_the_old_container_budgets() {
    let list = "- item\n".repeat(129);
    assert!(check(&list, Limits::default()).is_ok());
    assert_eq!(
        super::super::derive_review_body(&list).err().as_deref(),
        Some("list exceeds 128 items")
    );
}

#[test]
fn mermaid_count_allows_500_but_not_501_fences() {
    let fence = "```mermaid\nflowchart LR\nA --> B\n```\n\n";
    assert!(check(&fence.repeat(500), Limits::default()).is_ok());
    assert_eq!(
        check(&fence.repeat(501), Limits::default())
            .err()
            .as_deref(),
        Some("more than 500 Mermaid diagrams")
    );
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
