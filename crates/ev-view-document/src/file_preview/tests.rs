use super::*;
use ev_gui::{Modifiers, TestAppContext, point};

fn blocks(source: &str) -> Vec<Block> {
    let mut highlights = syntax::Highlights::new();
    prepare(source)
        .unwrap()
        .into_iter()
        .map(|block| block.restore(&mut highlights))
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
fn frontmatter_is_not_a_rule_or_setext_heading() {
    let result = blocks(
        "---\nname: writing\ndescription: >-\n  Write verified\n  documentation.\n---\n\n# Technical writing\n\nBody text.",
    );
    assert_eq!(result.len(), 3, "metadata, heading, and body");
    assert!(!matches!(&result[0], Block::Rule | Block::Heading(..)));
    assert!(matches!(&result[1], Block::Heading(1, text) if text.text == "Technical writing"));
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
fn complexity_keeps_nested_totals_and_checks_children_before_parent_size() {
    let code = |bytes| Block::Code {
        language: String::new(),
        text: "x".repeat(bytes),
    };
    let nested = Block::List {
        start: None,
        items: vec![
            vec![Block::Quote(vec![Block::Rule, code(3)])],
            vec![Block::Rule],
        ],
    };
    assert_eq!(complexity(&nested, 0), Ok(7));
    for bytes in [16 * 1024 - 1, 16 * 1024] {
        let list = Block::List {
            start: None,
            items: vec![vec![code(bytes)]],
        };
        assert_eq!(
            complexity(&list, 0),
            if bytes == 16 * 1024 - 1 {
                Ok(16 * 1024)
            } else {
                Err("a Markdown block exceeds preview complexity limits")
            }
        );
    }
    assert_eq!(
        complexity(&Block::Quote(vec![code(8192), code(8192)]), 0),
        Ok(16 * 1024)
    );
    assert_eq!(
        complexity(&Block::Quote(vec![code(8192), code(8192), Block::Rule]), 0),
        Err("a Markdown block exceeds preview complexity limits")
    );

    let too_many_items = Block::List {
        start: None,
        items: vec![Vec::new(); 129],
    };
    let children = vec![code(9000), code(9000), too_many_items];
    for parent in [
        Block::Quote(children.clone()),
        Block::List {
            start: None,
            items: vec![children],
        },
    ] {
        assert_eq!(complexity(&parent, 0), Err("list exceeds 128 items"));
    }
    let errors = vec![
        Block::Table {
            aligns: Vec::new(),
            head: Vec::new(),
            rows: vec![Vec::new(); 129],
            widths: markdown::Widths::default(),
        },
        code(16 * 1024 + 1),
    ];
    assert_eq!(
        complexity(&Block::Quote(errors.clone()), 0),
        Err("table exceeds 128 rows or 16 columns")
    );
    assert_eq!(
        complexity(&Block::Quote(errors.into_iter().rev().collect()), 0),
        Err("a Markdown block exceeds preview complexity limits")
    );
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
    let restored =
        std::thread::spawn(
            move || match prepared.restore(&mut syntax::Highlights::new()) {
                Block::Svg { source, hash, .. } => (source, hash),
                _ => panic!("restored SVG"),
            },
        )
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
    assert_eq!(blocks(source), markdown::parse_document(source));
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
    let prepared = prepare(source).unwrap();
    let highlights = Rc::make_mut(&mut preview.highlights);
    preview.blocks = prepared
        .into_iter()
        .map(|block| block.restore(highlights))
        .collect();
    preview.status = None;
    preview.list.reset(preview.blocks.len());
    preview.rebuild_find(cx);
    preview
}

#[ev_gui::test]
fn image_slots_preserve_duplicate_match(cx: &mut TestAppContext) {
    for source in [
        "> first Loading\n>\n> ![alt](image.png)\n>\n> alt (Loading image...)\n>\n> last Loading",
        "- first Loading\n\n  ![alt](image.png)\n\n  alt (Loading image...)\n\n  last Loading",
    ] {
        let preview = cx.new(|cx| ready(source, cx));
        preview.update(cx, |preview, cx| {
            preview.set_find_state(
                ev_view_editor::find::State {
                    query: "Loading".into(),
                    visible: true,
                },
                cx,
            );
            let bar = preview.find.bar.clone().unwrap();
            bar.update(cx, |_, cx| {
                cx.emit(ev_view_editor::find::Event::Next);
                cx.emit(ev_view_editor::find::Event::Next);
            });
        });
        preview.update(cx, |preview, cx| {
            assert_eq!(preview.find.active, Some(2));
            preview.install_image(
                "image.png".into(),
                Ok(std::sync::Arc::new(ev_gui::RenderImage::new(vec![
                    image::Frame::new(image::RgbaImage::new(1, 1)),
                ]))),
                cx,
            );
            assert_eq!(preview.find.active, Some(1), "{source}");
            assert_eq!(
                preview.find.ranges[1].0, 2,
                "the surviving leaf keeps its slot"
            );
        });
    }
}

#[ev_gui::test]
fn image_slots_preserve_list_copy_markers(cx: &mut TestAppContext) {
    let (preview, cx) =
        cx.add_window_view(|_, cx| ready("- ![alt](image.png)\n\n  following\n\n  trailing", cx));
    preview.update(cx, |preview, cx| {
        preview.install_image(
            "image.png".into(),
            Ok(std::sync::Arc::new(ev_gui::RenderImage::new(vec![
                image::Frame::new(image::RgbaImage::new(1, 1)),
            ]))),
            cx,
        );
        assert_eq!(preview.find.texts.len(), 3);
        assert!(preview.find.texts[0].0.is_empty());
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let (start, end) = preview.read_with(cx, |preview, _| {
        let selection = preview.selection.as_ref().unwrap();
        (
            selection.position_for_test(1, 0).unwrap(),
            selection.position_for_test(2, 8).unwrap(),
        )
    });
    cx.simulate_mouse_down(start, ev_gui::MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(end, Some(ev_gui::MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(end, ev_gui::MouseButton::Left, Modifiers::default());
    cx.simulate_keystrokes("cmd-c");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("- following\n\ntrailing")
    );
}

#[ev_gui::test]
fn image_slots_preserve_selection_between_repeated_images(cx: &mut TestAppContext) {
    let (preview, cx) = cx.add_window_view(|_, cx| {
        ready(
            "![alt](image.png)\n\nmiddle\n\n![alt](image.png)\n\nend",
            cx,
        )
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let (start, end) = preview.read_with(cx, |preview, _| {
        let selection = preview.selection.as_ref().unwrap();
        (
            selection.position_for_test(1, 0).unwrap(),
            selection.position_for_test(1, 6).unwrap(),
        )
    });
    cx.simulate_mouse_down(start, ev_gui::MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(end, Some(ev_gui::MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(end, ev_gui::MouseButton::Left, Modifiers::default());
    preview.update(cx, |preview, cx| {
        preview.install_image(
            "image.png".into(),
            Ok(std::sync::Arc::new(ev_gui::RenderImage::new(vec![
                image::Frame::new(image::RgbaImage::new(1, 1)),
            ]))),
            cx,
        );
    });
    cx.update(|window, cx| window.draw(cx).clear());
    cx.write_to_clipboard(ev_gui::ClipboardItem::new_string("sentinel".into()));
    cx.simulate_keystrokes("cmd-c");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("middle")
    );
}

#[ev_gui::test]
fn nested_image_removal_preserves_active_find(cx: &mut TestAppContext) {
    let preview = cx.new(|cx| ready("> hit\n>\n> ![alt](image.png)\n>\n> hit", cx));
    preview.update(cx, |preview, cx| {
        preview.set_find_state(
            ev_view_editor::find::State {
                query: "hit".into(),
                visible: true,
            },
            cx,
        );
        let bar = preview.find.bar.clone().unwrap();
        bar.update(cx, |_, cx| cx.emit(ev_view_editor::find::Event::Next));
    });
    preview.update(cx, |preview, cx| {
        assert_eq!(preview.find.active, Some(1));
        let token = preview.find.reveal.clone().unwrap();
        preview.install_image(
            "image.png".into(),
            Ok(std::sync::Arc::new(ev_gui::RenderImage::new(vec![
                image::Frame::new(image::RgbaImage::new(1, 1)),
            ]))),
            cx,
        );
        assert_eq!(preview.find.active, Some(1));
        assert!(Rc::ptr_eq(&token, preview.find.reveal.as_ref().unwrap()));
    });
    let (_, cx) = cx.add_window_view(|_, _| ForeignSelection {
        preview: preview.clone(),
    });
    cx.update(|window, cx| window.draw(cx).clear());
    cx.run_until_parked();
    preview.read_with(cx, |preview, _| {
        assert_eq!(preview.find.active, Some(1));
        assert!(preview.find.reveal.is_none());
    });
}

#[ev_gui::test]
fn image_updates_preserve_active_find_and_reveal(cx: &mut TestAppContext) {
    let (preview, cx) =
        cx.add_window_view(|_, cx| ready("before hit\n\n![alt](image.png)\n\nafter hit hit", cx));
    preview.update(cx, |preview, cx| {
        preview.set_find_state(
            ev_view_editor::find::State {
                query: "hit".into(),
                visible: true,
            },
            cx,
        );
        preview.find.active = Some(2);
        let token = Rc::new(std::cell::Cell::new(None));
        preview.find.reveal = Some(token.clone());
        preview.install_image("image.png".into(), Err("failed".into()), cx);
        assert_eq!(preview.find.active, Some(2));
        assert!(Rc::ptr_eq(&token, preview.find.reveal.as_ref().unwrap()));
        preview.install_image(
            "image.png".into(),
            Ok(std::sync::Arc::new(ev_gui::RenderImage::new(vec![
                image::Frame::new(image::RgbaImage::new(1, 1)),
            ]))),
            cx,
        );
        assert_eq!(preview.find.active, Some(2));
        assert!(Rc::ptr_eq(&token, preview.find.reveal.as_ref().unwrap()));
    });
}

#[ev_gui::test]
fn find_indexes_image_fallback_and_following_text(cx: &mut TestAppContext) {
    let (preview, cx) = cx.add_window_view(|_, cx| ready("![alt](image.png)\n\nafter", cx));
    preview.update(cx, |preview, cx| {
        preview.set_find_state(
            ev_view_editor::find::State {
                query: "Loading image".into(),
                visible: true,
            },
            cx,
        );
        assert_eq!(preview.find.texts[0].0.as_ref(), "alt (Loading image...)");
        assert_eq!(preview.find.ranges[0].0, 0);
        assert_eq!(preview.find.texts[1].0.as_ref(), "after");
        preview.install_image("image.png".into(), Err("failed".into()), cx);
        assert_eq!(preview.find.texts[0].0.as_ref(), "alt (failed)");
        assert!(preview.find.ranges.is_empty());
        preview.set_find_state(
            ev_view_editor::find::State {
                query: "failed".into(),
                visible: true,
            },
            cx,
        );
        assert_eq!(preview.find.ranges[0].0, 0);
        preview.set_find_state(
            ev_view_editor::find::State {
                query: "after".into(),
                visible: true,
            },
            cx,
        );
        assert_eq!(preview.find.ranges[0].0, 1);
        preview.install_image(
            "image.png".into(),
            Ok(std::sync::Arc::new(ev_gui::RenderImage::new(vec![
                image::Frame::new(image::RgbaImage::new(1, 1)),
            ]))),
            cx,
        );
        assert_eq!(preview.find.texts.len(), 2);
        assert!(preview.find.texts[0].0.is_empty());
        assert_eq!(preview.find.texts[1].0.as_ref(), "after");
        assert_eq!(preview.find.ranges[0].0, 1);
    });
    let (preview, cx) = cx.add_window_view(|_, cx| ready("![](empty.png)\n\nafter", cx));
    preview.read_with(cx, |preview, _| {
        assert_eq!(preview.find.texts[0].0.as_ref(), " (Loading image...)");
        assert_eq!(preview.find.texts[1].0.as_ref(), "after");
    });
}

#[ev_gui::test]
fn image_transition_preserves_unrelated_selection_and_copy(cx: &mut TestAppContext) {
    let (preview, cx) =
        cx.add_window_view(|_, cx| ready("before\n\n![alt](image.png)\n\nafter", cx));
    cx.update(|window, cx| window.draw(cx).clear());
    let (start, end) = preview.read_with(cx, |preview, _| {
        let selection = preview.selection.as_ref().unwrap();
        (
            selection.position_for_test(2, 0).unwrap(),
            selection.position_for_test(2, 5).unwrap(),
        )
    });
    cx.simulate_mouse_down(start, ev_gui::MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(end, Some(ev_gui::MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(end, ev_gui::MouseButton::Left, Modifiers::default());
    for success in [false, true] {
        preview.update(cx, |preview, cx| {
            let result = if success {
                Ok(std::sync::Arc::new(ev_gui::RenderImage::new(vec![
                    image::Frame::new(image::RgbaImage::new(1, 1)),
                ])))
            } else {
                Err("failed".into())
            };
            preview.install_image("image.png".into(), result, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("after")
        );
    }
}

#[ev_gui::test]
fn image_transition_preserves_preceding_selection(cx: &mut TestAppContext) {
    let (preview, cx) =
        cx.add_window_view(|_, cx| ready("before\n\n![alt](image.png)\n\nafter", cx));
    cx.update(|window, cx| window.draw(cx).clear());
    let (start, end) = preview.read_with(cx, |preview, _| {
        let selection = preview.selection.as_ref().unwrap();
        (
            selection.position_for_test(0, 0).unwrap(),
            selection.position_for_test(0, 6).unwrap(),
        )
    });
    cx.simulate_mouse_down(start, ev_gui::MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(end, Some(ev_gui::MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(end, ev_gui::MouseButton::Left, Modifiers::default());
    for success in [false, true] {
        preview.update(cx, |preview, cx| {
            let result = if success {
                Ok(std::sync::Arc::new(ev_gui::RenderImage::new(vec![
                    image::Frame::new(image::RgbaImage::new(1, 1)),
                ])))
            } else {
                Err("failed".into())
            };
            preview.install_image("image.png".into(), result, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("before")
        );
    }
}

#[ev_gui::test]
fn image_transition_invalidates_changed_selected_text(cx: &mut TestAppContext) {
    let (preview, cx) =
        cx.add_window_view(|_, cx| ready("before\n\n![alt](image.png)\n\nafter", cx));
    cx.update(|window, cx| window.draw(cx).clear());
    let (start, end) = preview.read_with(cx, |preview, _| {
        let selection = preview.selection.as_ref().unwrap();
        (
            selection.position_for_test(0, 0).unwrap(),
            selection.position_for_test(2, 5).unwrap(),
        )
    });
    cx.simulate_mouse_down(start, ev_gui::MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(end, Some(ev_gui::MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(end, ev_gui::MouseButton::Left, Modifiers::default());
    preview.update(cx, |preview, cx| {
        preview.install_image("image.png".into(), Err("failed".into()), cx);
    });
    cx.update(|window, cx| window.draw(cx).clear());
    cx.write_to_clipboard(ev_gui::ClipboardItem::new_string("sentinel".into()));
    cx.simulate_keystrokes("cmd-c");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("sentinel")
    );
}

#[ev_gui::test]
fn image_fallback_and_following_leaf_copy_in_order(cx: &mut TestAppContext) {
    let (preview, cx) = cx.add_window_view(|_, cx| ready("![](image.png)\n\nafter", cx));
    cx.update(|window, cx| window.draw(cx).clear());
    let (start, end) = preview.read_with(cx, |preview, _| {
        let selection = preview.selection.as_ref().unwrap();
        assert_eq!(selection.texts(0..2), preview.find.texts);
        (
            selection.position_for_test(0, 0).unwrap(),
            selection.position_for_test(1, 5).unwrap(),
        )
    });
    cx.simulate_mouse_down(start, ev_gui::MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(end, Some(ev_gui::MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(end, ev_gui::MouseButton::Left, Modifiers::default());
    cx.simulate_keystrokes("cmd-c");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some(" (Loading image...)\n\nafter")
    );
}

#[ev_gui::test]
fn find_indexes_rendered_text_and_clears_empty_query(cx: &mut TestAppContext) {
    let (preview, cx) = cx.add_window_view(|_, cx| ready(
        "---\ntitle: metadata hit\n---\n\n# **hit**\n\n[hit](https://hidden.example)\n\n<table><tr><th>hit</th></tr><tr><td>cell hit</td></tr></table>", cx));
    preview.update(cx, |preview, cx| {
        preview.set_find_state(
            ev_view_editor::find::State {
                query: "hit".into(),
                visible: true,
            },
            cx,
        );
        assert_eq!(preview.find.ranges.len(), 5);
        assert_eq!(preview.find_count(), "1/5");
        assert!(
            preview.find.reveal.is_none(),
            "passive transfer never reveals"
        );
        preview.set_find_state(
            ev_view_editor::find::State {
                query: "hidden.example".into(),
                visible: true,
            },
            cx,
        );
        assert_eq!(preview.find_count(), "no match");
        preview.set_find_state(
            ev_view_editor::find::State {
                query: String::new(),
                visible: true,
            },
            cx,
        );
        assert!(preview.find.ranges.is_empty());
        assert_eq!(preview.find_count(), "");
    });
}

#[ev_gui::test]
fn find_document_keys_navigate_and_escape_input(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys(ev_view_ui::editor::bindings()));
    let (preview, cx) = cx.add_window_view(|_, cx| ready("hit one\n\nhit two", cx));
    cx.update(|window, cx| {
        preview.update(cx, |preview, cx| {
            preview.set_find_state(
                ev_view_editor::find::State {
                    query: "hit".into(),
                    visible: true,
                },
                cx,
            );
            window.focus(&preview.focus);
        });
    });
    preview.update(cx, |preview, _| preview.find.state.visible = false);
    cx.simulate_keystrokes("n");
    preview.read_with(cx, |preview, _| {
        assert!(
            preview.find.state.visible,
            "repeat must show its active decoration"
        );
        assert_eq!(preview.find.active, Some(1));
    });
    cx.simulate_keystrokes("shift-n");
    preview.read_with(cx, |preview, _| assert_eq!(preview.find.active, Some(0)));
    cx.update(|window, cx| preview.update(cx, |preview, cx| preview.open_find(window, cx)));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| assert!(preview.read(cx).is_focused(window)));
}

#[ev_gui::test]
fn find_input_typing_and_enter_navigate(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys(ev_view_ui::editor::bindings()));
    let (preview, cx) = cx.add_window_view(|_, cx| ready("hit one\n\nhit two", cx));
    cx.update(|window, cx| preview.update(cx, |preview, cx| preview.open_find(window, cx)));
    cx.simulate_input("hit");
    cx.run_until_parked();
    preview.read_with(cx, |preview, _| assert_eq!(preview.find_count(), "1/2"));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    preview.read_with(cx, |preview, _| assert_eq!(preview.find_count(), "2/2"));
    cx.simulate_keystrokes("shift-enter");
    cx.run_until_parked();
    preview.read_with(cx, |preview, _| assert_eq!(preview.find_count(), "1/2"));
}

#[ev_gui::test]
fn duplicate_wide_tables_reveal_each_active_hit(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys(ev_view_ui::editor::bindings()));
    let table = format!(
        "| first | second |\n|---|---|\n{}| {} | needle |\n",
        "| filler | filler |\n".repeat(0),
        "x".repeat(120)
    );
    let source = format!("{table}\n{table}");
    let (preview, cx) = cx.add_window_view(|_, cx| ready(&source, cx));
    cx.simulate_resize(ev_gui::size(px(400.), px(350.)));
    cx.update(|window, cx| {
        preview.update(cx, |preview, cx| {
            preview.set_find_state(
                ev_view_editor::find::State {
                    query: "needle".into(),
                    visible: true,
                },
                cx,
            );
            preview.open_find(window, cx);
        });
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let close = cx.debug_bounds("find-close").unwrap();
    cx.simulate_click(close.center(), Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear());
    preview.read_with(cx, |preview, _| assert!(!preview.find.state.visible));
    for expected in [1, 0] {
        cx.simulate_keystrokes("n");
        for _ in 0..6 {
            cx.update(|window, cx| window.draw(cx).clear());
            cx.run_until_parked();
        }
        preview.read_with(cx, |preview, _| {
            assert_eq!(preview.find.active, Some(expected));
            let (leaf, range) = &preview.find.ranges[expected];
            let selection = preview.selection.as_ref().unwrap();
            let point = selection.position_for_test(*leaf, range.start).unwrap();
            let viewport = preview.list.viewport_bounds();
            assert!(
                point.x >= viewport.left() && point.x < viewport.right(),
                "hit {expected}: {point:?} outside {viewport:?}"
            );
            if expected == 1 {
                let (other_leaf, other_range) = &preview.find.ranges[0];
                let other = selection
                    .position_for_test(*other_leaf, other_range.start)
                    .unwrap();
                assert!(
                    other.x >= viewport.right(),
                    "other table must keep its own scroll: {other:?} {viewport:?}"
                );
            }
            assert!(
                point.y >= viewport.top() && point.y < viewport.bottom(),
                "hit {expected}: {point:?} outside {viewport:?}"
            );
        });
    }
}

#[ev_gui::test]
fn close_then_repeat_reveals_hit_in_tall_block(cx: &mut TestAppContext) {
    cx.update(|cx| cx.bind_keys(ev_view_ui::editor::bindings()));
    let source = format!("```\n{}needle\n```", "filler\n".repeat(80));
    let (preview, cx) = cx.add_window_view(|_, cx| ready(&source, cx));
    cx.simulate_resize(ev_gui::size(px(400.), px(300.)));
    cx.update(|window, cx| {
        preview.update(cx, |preview, cx| {
            preview.set_find_state(
                ev_view_editor::find::State {
                    query: "needle".into(),
                    visible: true,
                },
                cx,
            );
            preview.open_find(window, cx);
        });
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let close = cx.debug_bounds("find-close").unwrap().center();
    cx.simulate_click(close, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear());
    cx.simulate_keystrokes("n");
    for _ in 0..6 {
        cx.update(|window, cx| window.draw(cx).clear());
        cx.run_until_parked();
    }
    preview.read_with(cx, |preview, _| {
        assert!(preview.find.state.visible);
        let (leaf, range) = &preview.find.ranges[preview.find.active.unwrap()];
        let point = preview
            .selection
            .as_ref()
            .unwrap()
            .position_for_test(*leaf, range.start)
            .unwrap();
        let viewport = preview.list.viewport_bounds();
        assert!(
            point.y >= viewport.top() && point.y < viewport.bottom(),
            "{point:?} outside {viewport:?}"
        );
    });
}

#[ev_gui::test]
fn manual_scroll_cancels_pending_find_correction(cx: &mut TestAppContext) {
    let (preview, cx) = cx.add_window_view(|_, cx| ready("hit\n\nmore", cx));
    cx.update(|window, cx| window.draw(cx).clear());
    let position = cx.debug_bounds("preview-block-0").unwrap().center();
    preview.update(cx, |preview, _| {
        preview.find.reveal = Some(Rc::new(std::cell::Cell::new(None)));
    });
    cx.simulate_event(ev_gui::ScrollWheelEvent {
        position,
        delta: ev_gui::ScrollDelta::Pixels(point(px(0.), px(-40.))),
        ..Default::default()
    });
    preview.read_with(cx, |preview, _| assert!(preview.find.reveal.is_none()));
}

#[ev_gui::test]
fn rendered_link_launches_only_safe_destination(cx: &mut TestAppContext) {
    let (_, cx) =
        cx.add_window_view(|_, cx| ready("[documentation](https://example.com/docs)", cx));
    cx.update(|window, cx| window.draw(cx).clear());
    let bounds = cx.debug_bounds("preview-block-0").unwrap();
    cx.simulate_click(bounds.origin + point(px(4.), px(15.)), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/docs"));
}

#[ev_gui::test]
fn rendered_unsafe_link_never_opens(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, cx| ready("[documentation](javascript:alert)", cx));
    cx.update(|window, cx| window.draw(cx).clear());
    let bounds = cx.debug_bounds("preview-block-0").unwrap();
    cx.simulate_click(bounds.origin + point(px(4.), px(15.)), Modifiers::default());
    cx.run_until_parked();
    assert_eq!(cx.opened_url(), None);
}

#[ev_gui::test]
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

#[ev_gui::test]
fn preview_offscreen_tail_keeps_text_without_layouts(cx: &mut TestAppContext) {
    let mut counts = Vec::new();
    for rows in [100, 1000] {
        let source = "paragraph text\n\n".repeat(rows);
        let (preview, cx) = cx.add_window_view(|_, cx| ready(&source, cx));
        cx.update(|window, cx| window.draw(cx).clear());
        counts.push(preview.read_with(cx, |preview, _| {
            let selection = preview.selection.as_ref().unwrap();
            assert_eq!(selection.len(), rows);
            assert_eq!(selection.texts(0..rows), preview.find.texts);
            selection.layout_count_for_test()
        }));
    }
    assert_eq!(counts[0], counts[1], "offscreen tail must not add layouts");
    assert!(counts[1] < 100);
}

#[ev_gui::test]
fn selection_spans_virtualized_rows(cx: &mut TestAppContext) {
    let (preview, cx) =
        cx.add_window_view(|_, cx| ready("**First** paragraph.\n\nSecond paragraph.", cx));
    cx.update(|window, cx| window.draw(cx).clear());
    let first = cx.debug_bounds("preview-block-0").unwrap();
    let last = cx.debug_bounds("preview-block-1").unwrap();
    cx.simulate_mouse_down(
        first.origin + point(px(0.5), px(15.)),
        ev_gui::MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_move(
        point(last.right(), last.bottom() + px(4.)),
        Some(ev_gui::MouseButton::Left),
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        point(last.right(), last.bottom() + px(4.)),
        ev_gui::MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_keystrokes("cmd-c");
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("First paragraph.\n\nSecond paragraph.".into())
    );
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
        let preview = preview.read(cx);
        assert!(!preview.focus.is_focused(window));
        assert!(preview.selection.as_ref().unwrap().is_focused(window));
        assert!(preview.is_focused(window));
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| assert!(preview.read(cx).is_focused(window)));
}

#[ev_gui::test]
fn selection_focus_survives_virtualized_scroll(cx: &mut TestAppContext) {
    use std::fmt::Write as _;
    let source = (0..100).fold(String::new(), |mut source, i| {
        writeln!(source, "paragraph {i:03}\n").unwrap();
        source
    });
    let (preview, cx) = cx.add_window_view(|_, cx| ready(&source, cx));
    cx.simulate_resize(ev_gui::size(px(800.), px(300.)));
    cx.update(|window, cx| window.draw(cx).clear());
    let first = cx.debug_bounds("preview-block-0").unwrap();
    let second = cx.debug_bounds("preview-block-1").unwrap();
    cx.simulate_mouse_down(
        first.origin + point(px(0.5), px(15.)),
        ev_gui::MouseButton::Left,
        Modifiers::default(),
    );
    let end = point(second.right(), second.bottom() + px(4.));
    cx.simulate_mouse_move(end, Some(ev_gui::MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(end, ev_gui::MouseButton::Left, Modifiers::default());
    cx.simulate_keystrokes("cmd-c");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("paragraph 000\n\nparagraph 001")
    );
    cx.simulate_event(ev_gui::ScrollWheelEvent {
        position: first.center(),
        delta: ev_gui::ScrollDelta::Pixels(point(px(0.), px(-600.))),
        ..Default::default()
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear();
        let preview = preview.read(cx);
        assert!(preview.list.logical_scroll_top().item_ix > 1);
        assert!(preview.selection.as_ref().unwrap().is_focused(window));
        assert!(preview.is_focused(window));
    });
}

#[ev_gui::test]
fn ordinary_code_table_and_diagram_source_own_preview_focus(cx: &mut TestAppContext) {
    for (source, expected) in [
        ("```rust\nlet value = 1;\n```", "let value = 1;"),
        ("| Field |\n|---|\n| value |", "Field\nvalue"),
        (
            "```mermaid\nflowchart LR\nA --> B\n```",
            "flowchart LR\nA --> B",
        ),
    ] {
        let (preview, cx) = cx.add_window_view(|_, cx| {
            let mut preview = ready(source, cx);
            if let Block::Diagram { hash, .. } = &preview.blocks[0] {
                Rc::make_mut(&mut preview.sources).insert(*hash);
                preview.rebuild_find(cx);
            }
            preview
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let (start, end) = preview.read_with(cx, |preview, _| {
            let selection = preview.selection.as_ref().unwrap();
            let last = selection.len() - 1;
            let bytes = selection.texts(last..last + 1)[0].0.len();
            (
                selection.position_for_test(0, 0).unwrap(),
                selection.position_for_test(last, bytes).unwrap(),
            )
        });
        cx.simulate_mouse_down(start, ev_gui::MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(end, Some(ev_gui::MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(end, ev_gui::MouseButton::Left, Modifiers::default());
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(expected),
            "{source}"
        );
        cx.update(|window, cx| assert!(preview.read(cx).is_focused(window)));
    }
}

struct ForeignSelection {
    preview: ev_gui::Entity<FilePreview>,
}

impl Render for ForeignSelection {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().child(self.preview.clone()))
            .child(
                div()
                    .id("foreign")
                    .debug_selector(|| "foreign-selection".into())
                    .h(px(60.))
                    .child(selection::plain("foreign text")),
            )
    }
}

#[ev_gui::test]
fn foreign_selection_does_not_own_preview_focus(cx: &mut TestAppContext) {
    let preview = cx.new(|cx| ready("ordinary body", cx));
    let (_, cx) = cx.add_window_view(|_, _| ForeignSelection {
        preview: preview.clone(),
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let body = cx.debug_bounds("preview-block-0").unwrap();
    cx.simulate_click(body.origin + point(px(2.), px(15.)), Modifiers::default());
    cx.update(|window, cx| assert!(preview.read(cx).is_focused(window)));
    let foreign = cx.debug_bounds("foreign-selection").unwrap();
    cx.simulate_mouse_down(
        foreign.origin + point(px(0.5), px(10.)),
        ev_gui::MouseButton::Left,
        Modifiers::default(),
    );
    let end = point(foreign.right(), foreign.top() + px(10.));
    cx.simulate_mouse_move(end, Some(ev_gui::MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(end, ev_gui::MouseButton::Left, Modifiers::default());
    cx.simulate_keystrokes("cmd-c");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("foreign text")
    );
    cx.update(|window, cx| assert!(!preview.read(cx).is_focused(window)));
}

#[test]
fn prepared_fences_reuse_editor_syntax_and_aliases() {
    for language in [
        "json",
        "JSON",
        "javascript",
        "js",
        "typescript",
        "ts",
        "rust",
        "rs",
        "python",
        "py",
        "bash",
        "sh",
    ] {
        let source = match language.to_ascii_lowercase().as_str() {
            "json" => "{\"x\": 42}",
            "rust" | "rs" => "fn main() { let x = 42; }",
            "python" | "py" => "x = 42",
            "bash" | "sh" => "# comment\necho hello",
            _ => "const x = 42;",
        };
        let blocks = prepare(&format!("```{language}\n{source}\n```")).unwrap();
        let mut highlights = std::collections::HashMap::new();
        blocks.into_iter().next().unwrap().restore(&mut highlights);
        assert!(
            !highlights[&crate::markdown::code_hash(Some(language), source)].is_empty(),
            "{language}"
        );
    }
}

#[ev_gui::test]
fn diagram_expansion_escape_and_backdrop_restore_preview(cx: &mut TestAppContext) {
    let (preview, cx) =
        cx.add_window_view(|_, cx| ready("```mermaid\nflowchart LR\nA --> B\n```", cx));
    cx.update(|window, cx| window.draw(cx).clear());
    let bounds = cx.debug_bounds("preview-block-0").unwrap();
    let inside = bounds.origin + point(px(100.), px(60.));
    cx.simulate_click(inside, Modifiers::default());
    preview.read_with(cx, |p, _| assert!(p.expanded.is_some()));
    cx.update(|window, cx| {
        let preview = preview.read(cx);
        assert!(preview.modal_focus.is_focused(window));
        assert!(preview.focus.contains_focused(window, cx));
        assert!(!preview.is_focused(window));
    });
    cx.simulate_keystrokes("escape");
    preview.read_with(cx, |p, _| assert!(p.expanded.is_none()));
    cx.update(|window, cx| assert!(preview.read(cx).focus.is_focused(window)));
    cx.update(|window, cx| window.draw(cx).clear());
    cx.simulate_click(inside, Modifiers::default());
    preview.read_with(cx, |p, _| assert!(p.expanded.is_some()));
    cx.simulate_click(point(px(1.), px(1.)), Modifiers::default());
    preview.read_with(cx, |p, _| assert!(p.expanded.is_none()));
    cx.update(|window, cx| assert!(preview.read(cx).focus.is_focused(window)));
}

#[test]
fn unknown_fences_fall_back_and_prepared_spans_preserve_source_bytes() {
    assert_eq!(syntax::highlight("unknown", "anything"), []);
    let text = "{\"unicode\": \"é\", \"n\": 42}  ";
    let spans = syntax::highlight("json", text);
    assert_ne!(spans, []);
    for span in spans {
        assert!(text.get(span.range).is_some());
    }
    let prepared = prepare(&format!("```json\n{text}\n```")).unwrap();
    assert!(
        matches!(prepared.into_iter().next().unwrap().restore(&mut syntax::Highlights::new()), Block::Code { text: source, .. } if source == text)
    );
}

#[ev_gui::test]
fn image_count_limit_and_drop_cancellation_are_preview_owned(cx: &mut TestAppContext) {
    let mut source = String::new();
    for i in 0..10 {
        use std::fmt::Write;
        writeln!(&mut source, "![alt{i}](data:blocked{i})\n").unwrap();
    }
    let preview = cx.new(|cx| FilePreview::new(source, cx));
    cx.run_until_parked();
    let cancel = preview.read_with(cx, |preview, _| {
        assert_eq!(preview.images.len(), 10);
        assert!(
            preview.images["data:blocked8"]
                .as_ref()
                .unwrap_err()
                .contains("More than 8")
        );
        assert!(preview.images["data:blocked0"].is_err());
        preview.cancel.clone()
    });
    drop(preview);
    cx.update(|_| {});
    cx.run_until_parked();
    assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
    let replacement = cx.new(|cx| FilePreview::new("# replacement".into(), cx));
    cx.run_until_parked();
    replacement.read_with(cx, |p, _| {
        assert!(p.images.is_empty());
        assert!(p.expanded.is_none());
    });
}

#[test]
fn identical_fence_text_keeps_language_specific_highlights() {
    let blocks =
        prepare("```javascript\nconst x = 42;\n```\n```unknown\nconst x = 42;\n```").unwrap();
    let mut highlights = std::collections::HashMap::new();
    for block in blocks {
        block.restore(&mut highlights);
    }
    assert_eq!(highlights.len(), 2);
}

#[ev_gui::test]
fn rendered_table_uses_a_wider_measure_and_refits_on_resize(cx: &mut TestAppContext) {
    let description = "A long description with spaces that should fill the preview pane instead of wrapping in a narrow column. ".repeat(4);
    let source = format!("| Work | Description |\n|---|---|\n| PREVIEW-1 | {description} |\n");
    let (preview, cx) = cx.add_window_view(|_, cx| ready(&source, cx));
    for width in [1400., 600., 1200.] {
        cx.simulate_resize(ev_gui::size(px(width), px(900.)));
        // width discovery defers one update; draw again with the fitted columns.
        cx.update(|window, cx| window.draw(cx).clear());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        let table = cx.debug_bounds("table").unwrap();
        let column = (width - 48.).min(960.);
        assert!(
            (f32::from(table.size.width) - column).abs() < 3.,
            "pane {width}: table {table:?}, column {column}"
        );
        assert!(
            (f32::from(table.left()) - (width - column) / 2.).abs() < 1.,
            "table starts at the technical margin in pane {width}: {table:?}"
        );
        preview.read_with(cx, |preview, _| assert_eq!(preview.width, Some(width)));
    }
}

#[ev_gui::test]
fn document_prose_has_a_reading_measure_and_responsive_gutters(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, cx| ready("# A document\n\nReadable prose.", cx));
    for width in [1440., 900., 500., 280.] {
        cx.simulate_resize(ev_gui::size(px(width), px(900.)));
        cx.update(|window, cx| window.draw(cx).clear());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        let heading = cx.debug_bounds("preview-block-0").unwrap();
        let prose = cx.debug_bounds("preview-block-1").unwrap();
        let measure = (width - 48.).min(680.);
        assert_eq!(f32::from(prose.size.width), measure, "pane {width}");
        assert_eq!(heading.left(), prose.left());
        assert_eq!(f32::from(prose.left()), (width - measure) / 2.);
        assert_eq!(f32::from(heading.top()), document::TOP);
    }
}

#[ev_gui::test]
fn nested_table_uses_only_the_room_inside_its_quote_and_list(cx: &mut TestAppContext) {
    let source = "> - | Field |\n>   |---|\n>   | A description with spaces that wraps in its own container |\n";
    let (_, cx) = cx.add_window_view(|_, cx| ready(source, cx));
    for width in [1400., 500., 280.] {
        cx.simulate_resize(ev_gui::size(px(width), px(900.)));
        cx.update(|window, cx| window.draw(cx).clear());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        let parent = cx.debug_bounds("preview-block-0").unwrap();
        let viewport = cx.debug_bounds("table-viewport").unwrap();
        let table = cx.debug_bounds("table").unwrap();
        assert_eq!(table.left(), parent.left() + px(40.));
        assert!(viewport.right() <= parent.right() + px(2.));
        assert!((f32::from(table.size.width) - (f32::from(parent.size.width) - 40.)).abs() < 2.);
    }
}

#[ev_gui::test]
fn document_copy_preserves_structure_without_code_labels(cx: &mut TestAppContext) {
    let source = "# Title\n\nIntro `code`.\n\n- First\n  - Nested\n\n```rust\nlet x = 1;\n```\n\n> Quoted.\n\n| Field | Value |\n|---|---|\n| name | reader |\n";
    let (_, cx) = cx.add_window_view(|_, cx| ready(source, cx));
    cx.simulate_resize(ev_gui::size(px(1000.), px(1400.)));
    cx.update(|window, cx| window.draw(cx).clear());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    let first = cx.debug_bounds("preview-block-0").unwrap();
    let last = cx.debug_bounds("table").unwrap();
    cx.simulate_mouse_down(
        first.origin + point(px(0.5), px(15.)),
        ev_gui::MouseButton::Left,
        Modifiers::default(),
    );
    let end = point(last.right(), last.bottom() + px(4.));
    cx.simulate_mouse_move(end, Some(ev_gui::MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(end, ev_gui::MouseButton::Left, Modifiers::default());
    cx.simulate_keystrokes("cmd-c");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some(
            "Title\n\nIntro code.\n\n- First\n  - Nested\n\nlet x = 1;\n\nQuoted.\n\nField\tValue\nname\treader"
        )
    );
}

#[ev_gui::test]
fn pane_width_change_preserves_reader_position(cx: &mut TestAppContext) {
    let (preview, cx) = cx.add_window_view(|_, cx| ready(&"## Heading\n\nparagraph\n\n```rust\nlet x = 1;\n```\n\n| Field | Value |\n|---|---|\n| a | b |\n\n".repeat(25), cx));
    cx.simulate_resize(ev_gui::size(px(1200.), px(600.)));
    cx.update(|window, cx| window.draw(cx).clear());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    preview.update(cx, |preview, cx| {
        preview.list.scroll_to(ev_gui::ListOffset {
            item_ix: 40,
            offset_in_item: px(7.),
        });
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear());
    cx.simulate_resize(ev_gui::size(px(600.), px(600.)));
    cx.update(|window, cx| window.draw(cx).clear());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    preview.read_with(cx, |preview, _| {
        assert_eq!(preview.width, Some(600.));
        let top = preview.list.logical_scroll_top();
        assert_eq!(top.item_ix, 40);
        assert_eq!(top.offset_in_item, px(7.));
    });
}

#[ev_gui::test]
fn image_result_installation_preserves_reader_position(cx: &mut TestAppContext) {
    let preview = cx.new(|cx| ready(&"paragraph\n\n".repeat(100), cx));
    let image = std::sync::Arc::new(ev_gui::RenderImage::new(vec![image::Frame::new(
        image::RgbaImage::new(1, 1),
    )]));
    for result in [Ok(image), Err("Image unavailable".into())] {
        preview.update(cx, |preview, cx| {
            preview.list.scroll_to(ev_gui::ListOffset {
                item_ix: 40,
                offset_in_item: px(7.),
            });
            preview.install_image("image.png".into(), result, cx);
            assert!(preview.images.contains_key("image.png"));
            let top = preview.list.logical_scroll_top();
            assert_eq!(top.item_ix, 40);
            assert_eq!(top.offset_in_item, px(7.));
        });
    }
}

const METADATA: &str = "---\nname: agi-technical-writing\ndescription: >-\n  Write verified documentation\n  with the reader in mind.\ndisable-model-invocation: false\ntags: [writing, documentation]\n---\n\n# Technical writing\n\nHelp the reader complete a task.";

#[test]
fn frontmatter_transport_and_highlights_preserve_the_document() {
    assert_eq!(blocks(METADATA), markdown::parse_document(METADATA));
    let prepared = prepare(METADATA).unwrap();
    let mut highlights = std::collections::HashMap::new();
    prepared
        .into_iter()
        .next()
        .unwrap()
        .restore(&mut highlights);
    let Block::Frontmatter(metadata) = &blocks(METADATA)[0] else {
        panic!("metadata");
    };
    assert_ne!(
        highlights[&markdown::code_hash(Some("yaml"), &metadata.source)].len(),
        0
    );
    assert_eq!(
        markdown::parse(METADATA).len(),
        4,
        "message parsing is unchanged"
    );
}

#[test]
fn yaml_is_not_checked_as_markdown_and_fallback_keeps_body() {
    let fake_fences = "  ```mermaid\n  flowchart LR\n  A --> B\n  ```\n".repeat(9);
    let yaml = format!("---\ndescription: |\n{fake_fences}---\n# Body");
    assert!(prepare(&yaml).is_ok());
    assert!(
        prepare(&format!(
            "---\nvalue:\n{}deep: x\n---\n# Body",
            " ".repeat(80)
        ))
        .is_ok()
    );
    for yaml in [
        "broken: [unterminated".to_string(),
        format!("value: {}", "x".repeat(20_000)),
        format!("value: {}x", "[".repeat(100)),
    ] {
        let result = blocks(&format!("---\n{yaml}\n---\n# Body"));
        assert!(matches!(&result[0], Block::Frontmatter(metadata) if metadata.fields.is_err()));
        assert!(matches!(&result[1], Block::Heading(1, text) if text.text == "Body"));
    }
    assert!(
        prepare(
            "---\na: b\n---\n> > > > > > > > > > > > > > > > > > > > > > > > > > > > > > > > > body"
        )
        .is_err()
    );
}

#[ev_gui::test]
fn metadata_refits_and_source_toggle_preserves_anchor(cx: &mut TestAppContext) {
    let source = format!("{METADATA}\n\n{}", "paragraph\n\n".repeat(100));
    let (preview, cx) = cx.add_window_view(|_, cx| ready(&source, cx));
    for width in [1000., 380., 800.] {
        cx.simulate_resize(ev_gui::size(px(width), px(900.)));
        cx.update(|window, cx| window.draw(cx).clear());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        let card = cx.debug_bounds("frontmatter").unwrap();
        assert!(card.left() >= px(16.));
        assert!(card.right() <= px(width - 16.));
        let switch = cx.debug_bounds("frontmatter-source").unwrap();
        cx.simulate_click(switch.center(), Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        preview.read_with(cx, |preview, _| {
            assert_eq!(preview.sources.len(), 1);
            assert_eq!(preview.list.logical_scroll_top().item_ix, 0);
            assert!(preview.expanded.is_none());
        });
        cx.simulate_click(switch.center(), Modifiers::default());
        preview.read_with(cx, |preview, _| assert!(preview.sources.is_empty()));
    }
    preview.update(cx, |preview, _| {
        preview.list.scroll_to(ev_gui::ListOffset {
            item_ix: 40,
            offset_in_item: px(7.),
        });
    });
    let toggle = preview.read_with(cx, |preview, _| preview.toggle.clone());
    cx.update(|window, cx| toggle(123, window, cx));
    preview.read_with(cx, |preview, _| {
        let top = preview.list.logical_scroll_top();
        assert_eq!(top.item_ix, 40);
        assert_eq!(top.offset_in_item, px(7.));
    });
}

#[ev_gui::test]
fn metadata_copies_as_property_rows(cx: &mut TestAppContext) {
    for (source, expected) in [
        // values stay plain.
        (
            "---\nname: 'A **literal** name'\nenabled: false\n---\n",
            "name\tA **literal** name\nenabled\tfalse",
        ),
        // scalar whitespace.
        (
            "---\nspaces: '   '\npadded: 'value  '\nliteral: |+\n  line\n\n---\n",
            "spaces\t   \npadded\tvalue  \nliteral\tline\n\n",
        ),
        // nested sequence depth.
        (
            "---\ngroups:\n  - [one, two]\n  - [three]\n---\n",
            "groups\n\n- - one\n  - two\n- - three",
        ),
        // mapping items.
        (
            "---\npeople: [{name: Ada, role: author}, {name: Bob, role: reader}]\n---\n",
            "people\n\n- name: Ada\n  role: author\n- name: Bob\n  role: reader",
        ),
        // nested keys.
        (
            "---\nouter: {inner: value}\nother: text\n---\n",
            "outer\n  inner\tvalue\nother\ttext",
        ),
    ] {
        assert_metadata_copy(cx, source, expected);
    }
}

fn assert_metadata_copy(cx: &mut TestAppContext, source: &str, expected: &str) {
    let (_, cx) = cx.add_window_view(|_, cx| ready(source, cx));
    cx.simulate_resize(ev_gui::size(px(800.), px(600.)));
    cx.update(|window, cx| window.draw(cx).clear());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    let bounds = cx.debug_bounds("frontmatter").unwrap();
    let key = cx.debug_bounds("frontmatter-key-0").unwrap();
    cx.simulate_mouse_down(
        point(key.left() + px(0.5), key.top() + px(8.)),
        ev_gui::MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_move(
        point(bounds.right() - px(17.), bounds.bottom() - px(1.)),
        Some(ev_gui::MouseButton::Left),
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        point(bounds.right() - px(17.), bounds.bottom() - px(1.)),
        ev_gui::MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_keystrokes("cmd-c");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some(expected)
    );
    assert_eq!(cx.opened_url(), None);
}

#[test]
fn highlight_handoff_keeps_depth_first_overwrites_including_empty_spans() {
    use crate::file_editor::syntax::{Kind, Span};
    use prepared::Prepared;

    let first = vec![Span {
        range: 0..1,
        kind: Kind::Keyword,
    }];
    let second = vec![Span {
        range: 1..2,
        kind: Kind::String,
    }];
    let code = |text: &str, spans| Prepared::Code("rust".into(), text.into(), spans);
    for last in [first.clone(), second.clone(), Vec::new()] {
        let prepared = vec![
            Prepared::Quote(vec![
                code("ab", first.clone()),
                Prepared::List(
                    None,
                    vec![
                        vec![code("xy", first.clone())],
                        vec![Prepared::Quote(vec![code("xy", second.clone())])],
                    ],
                ),
            ]),
            code("ab", last.clone()),
        ];
        let mut highlights = syntax::Highlights::new();
        let restored: Vec<_> = prepared
            .into_iter()
            .map(|block| block.restore(&mut highlights))
            .collect();
        assert_eq!(highlights[&markdown::code_hash(Some("rust"), "ab")], last);
        assert_eq!(highlights[&markdown::code_hash(Some("rust"), "xy")], second);
        assert_eq!(restored.len(), 2);
        assert!(matches!(&restored[0], Block::Quote(_)));
        assert!(matches!(&restored[1], Block::Code { text, .. } if text == "ab"));
    }
}

#[test]
fn highlight_handoff_preserves_nested_blocks_and_spans() {
    let source = "---\nkey: value\n---\n\n> ```rust\n> let answer = 42;\n> ```\n\n- ```json\n  {\"x\":42}\n  ```\n";
    let prepared = prepare(source).unwrap();
    let mut highlights = std::collections::HashMap::new();
    let restored: Vec<_> = prepared
        .into_iter()
        .map(|block| block.restore(&mut highlights))
        .collect();
    assert_eq!(restored, markdown::parse_document(source));
    assert_eq!(highlights.len(), 3);
    for (language, text) in [("rust", "let answer = 42;"), ("json", "{\"x\":42}")] {
        let spans = &highlights[&markdown::code_hash(Some(language), text)];
        assert!(!spans.is_empty(), "{language}");
        assert!(
            spans
                .iter()
                .all(|span| text.get(span.range.clone()).is_some())
        );
    }
}

#[test]
fn image_handoff_preserves_occurrence_dimensions() {
    let source = "<img src='same.png' width='120'>\n\n<img src='same.png' height='80'>";
    assert_eq!(blocks(source), markdown::parse_document(source));
}

#[ev_gui::test]
fn installed_preview_image_has_bounded_aspect_ratio(cx: &mut TestAppContext) {
    let (preview, cx) = cx.add_window_view(|_, cx| ready("<img src='test.png' width='120'>", cx));
    preview.update(cx, |preview, cx| {
        preview.install_image(
            "test.png".into(),
            Ok(std::sync::Arc::new(ev_gui::RenderImage::new(vec![
                image::Frame::new(image::RgbaImage::new(400, 200)),
            ]))),
            cx,
        );
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let bounds = cx.debug_bounds("preview-block-0").unwrap();
    assert_eq!(bounds.size.height, px(60.));
    assert!(bounds.size.width <= px(markdown::document::MEASURE));
}

#[ev_gui::test]
fn html_table_refits_and_copies_native_cells_in_order(cx: &mut TestAppContext) {
    let source = "# Synthetic\n\n<table><thead><tr><th>Profile</th><th>Source</th></tr></thead><tbody><tr><td><pre><code>{\n  &quot;é&quot;: <strong>bold value</strong>\n}</code></pre></td><td>recipe<br>attribute</td></tr></tbody></table>";
    let (_, cx) = cx.add_window_view(|_, cx| ready(source, cx));
    for width in [1200., 600., 1000.] {
        cx.simulate_resize(ev_gui::size(px(width), px(900.)));
        cx.update(|window, cx| window.draw(cx).clear());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        let table = cx.debug_bounds("table").unwrap();
        assert!((f32::from(table.size.width) - (width - 48.).min(960.)).abs() < 3.);
    }
    let first = cx.debug_bounds("preview-block-0").unwrap();
    let last = cx.debug_bounds("table").unwrap();
    cx.simulate_mouse_down(
        first.origin + point(px(0.5), px(15.)),
        ev_gui::MouseButton::Left,
        Modifiers::default(),
    );
    let end = point(last.right(), last.bottom() + px(4.));
    cx.simulate_mouse_move(end, Some(ev_gui::MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(end, ev_gui::MouseButton::Left, Modifiers::default());
    cx.simulate_keystrokes("cmd-c");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("Synthetic\n\nProfile\tSource\n{\n  \"é\": bold value\n}\trecipe\nattribute")
    );
}
