use super::*;
use gpui::{Modifiers, TestAppContext, point};

fn blocks(source: &str) -> Vec<Block> {
    prepare(source)
        .unwrap()
        .into_iter()
        .map(prepared::Prepared::restore)
        .collect()
}

#[test]
fn empty_and_unsaved_drafts() {
    assert_eq!(blocks(""), Vec::<Block>::new());
    let result = blocks("# Unsaved draft\n\n**new** text");
    assert!(matches!(&result[0], Block::Heading(1, text) if text.text == "Unsaved draft"));
    assert!(matches!(&result[1], Block::Paragraph(text) if text.text == "new text"));
}

#[test]
fn rejects_byte_line_and_nesting_limits() {
    assert!(prepare(&"x".repeat(MAX_BYTES + 1)).is_err());
    assert!(prepare(&"x\n".repeat(MAX_LINES + 1)).is_err());
    assert!(prepare(&format!("{} x", ">".repeat(33))).is_err());
    assert!(prepare(&format!("{}- x", "  ".repeat(33))).is_err());
    assert!(prepare(&format!("{}x", "> ".repeat(15))).is_ok());
}

#[test]
fn refuses_expensive_rows_but_allows_many_virtualized_blocks() {
    assert!(prepare(&"paragraph\n\n".repeat(1500)).is_ok());
    assert!(prepare(&"- item\n".repeat(129)).is_err());
    assert!(prepare(&"word ".repeat(4000)).is_err());
    let table = format!("| a |\n|---|\n{}", "| b |\n".repeat(129));
    assert!(prepare(&table).is_err());
}

#[test]
fn bounds_mermaid_before_shared_parser() {
    let diagram = "```mermaid\nflowchart LR\nA --> B\n```\n\n";
    assert!(prepare(&diagram.repeat(8)).is_ok());
    assert!(prepare(&diagram.repeat(9)).is_err());
    assert!(
        prepare(&format!(
            "```mermaid\nflowchart LR\n{}\n```",
            "A --> B;".repeat(100)
        ))
        .is_err()
    );
    assert!(prepare(&format!("```mermaid\n{}\n```", "x".repeat(2049))).is_err());
    assert!(matches!(
        &blocks(diagram)[0],
        Block::Diagram { problem: None, .. }
    ));
}

#[test]
fn svg_preparation_restores_shared_source_without_validation() {
    fn assert_send<T: Send>() {}
    assert_send::<prepared::Prepared>();
    let original = markdown::parse("```svg\nnot XML <svg broken\n```")
        .pop()
        .unwrap();
    let Block::Svg { source, hash, .. } = &original else {
        panic!("closed SVG fence")
    };
    let source = source.clone();
    let hash = *hash;
    let prepared = prepared::Prepared::take(original);
    let restored = std::thread::spawn(move || match prepared.restore() {
        Block::Svg { source, hash, .. } => (source, hash),
        _ => panic!("restored SVG"),
    })
    .join()
    .unwrap();
    assert!(std::sync::Arc::ptr_eq(&source, &restored.0));
    assert_eq!(hash, restored.1);
    assert_eq!(
        blocks("> ```SVG\n> not XML <svg broken\n> ```"),
        markdown::parse("> ```SVG\n> not XML <svg broken\n> ```")
    );
}

#[test]
fn svg_preview_complexity_counts_source_bytes() {
    let source = "```svg\n<svg/>\n```";
    let result = blocks(source);
    assert_eq!(complexity(&result[0], 0), Ok("<svg/>".len()));
    assert!(prepare(&format!("```svg\n{}\n```", "x".repeat(16 * 1024))).is_ok());
    assert!(prepare(&format!("```svg\n{}\n```", "x".repeat(16 * 1024 + 1))).is_err());
}

#[test]
fn transfers_nested_tables_and_safe_links_without_execution() {
    let source = "> | [safe](https://example.com) |\n> |---|\n> | [unsafe](javascript:alert) |\n\n<script>alert('x')</script>\n\n![alt](https://example.com/image.png)";
    assert_eq!(blocks(source), markdown::parse(source));
    let result = blocks(
        "[safe](https://example.com) [bad](file:///tmp/x) [bad](javascript:alert) ![alt](https://example.com/i.png)",
    );
    let Block::Paragraph(text) = &result[0] else {
        panic!("paragraph")
    };
    assert_eq!(text.links.len(), 1);
    assert_eq!(text.links[0].1, "https://example.com");
}

// install completed blocks synchronously here so the test isolates list rendering
// and hit testing rather than executor scheduling.
fn ready(source: &str, cx: &mut Context<FilePreview>) -> FilePreview {
    let mut preview = FilePreview::new(String::new(), cx);
    preview.parsing = None;
    preview.blocks = blocks(source);
    preview.status = None;
    preview.list.reset(preview.blocks.len());
    preview
}

#[gpui::test]
fn rendered_link_launches_only_safe_destination(cx: &mut TestAppContext) {
    let (_, cx) =
        cx.add_window_view(|_, cx| ready("[documentation](https://example.com/docs)", cx));
    cx.update(|window, cx| window.draw(cx).clear());
    // a full-width row centers its readable column in the test viewport.
    let width = cx.update(|window, _| f32::from(window.viewport_size().width));
    let x = ((width - theme::MEASURE).max(32.) / 2.) + 4.;
    cx.simulate_click(point(px(x), px(14.)), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/docs"));
}

#[gpui::test]
fn rendered_unsafe_link_never_opens(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, cx| ready("[documentation](javascript:alert)", cx));
    cx.update(|window, cx| window.draw(cx).clear());
    let width = cx.update(|window, _| f32::from(window.viewport_size().width));
    let x = ((width - theme::MEASURE).max(32.) / 2.) + 4.;
    cx.simulate_click(point(px(x), px(14.)), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(cx.opened_url(), None);
}

#[gpui::test]
fn background_parse_updates_and_drop_is_safe(cx: &mut TestAppContext) {
    let preview = cx.new(|cx| FilePreview::new("# draft".into(), cx));
    cx.run_until_parked();
    preview.read_with(cx, |preview, _| {
        assert!(preview.status.is_none());
        assert_eq!(preview.blocks.len(), 1);
    });
    let dropped = cx.new(|cx| FilePreview::new("paragraph\n\n".repeat(1500), cx));
    drop(dropped);
    cx.run_until_parked();
}

#[gpui::test]
fn selection_spans_virtualized_rows(cx: &mut TestAppContext) {
    let (_, cx) =
        cx.add_window_view(|_, cx| ready("**First** paragraph.\n\nSecond paragraph.", cx));
    cx.update(|window, cx| window.draw(cx).clear());
    let width = cx.update(|window, _| f32::from(window.viewport_size().width));
    let x = (width - theme::MEASURE).max(32.) / 2.;
    cx.simulate_mouse_down(
        point(px(x), px(14.)),
        gpui::MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_move(
        point(px(width - 20.), px(100.)),
        Some(gpui::MouseButton::Left),
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        point(px(width - 20.), px(100.)),
        gpui::MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_keystrokes("cmd-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("First paragraph.\n\nSecond paragraph.".into())
    );
}
