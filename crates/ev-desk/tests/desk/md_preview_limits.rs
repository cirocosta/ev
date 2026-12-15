//! Preview budgets apply before rows reach the window; an oversized
//! diagram keeps its bounded source and the document around it.

use std::sync::Arc;

use crate::md_preview::{painted, shown, toggle, with_file};
use ev_desk::md_preview::derive;
use ev_live::RowBody;
use ev_live::row::document::Piece;
use ev_live::row::model::BlockKind;

#[test]
fn front_matter_is_not_document_nesting_with_a_bom_or_crlf() {
    let source = format!(
        "\u{feff}---\r\nkey:\r\n{}value\r\n---\r\n\r\n# Body\r\n",
        " ".repeat(65)
    );
    assert!(derive(&source, Arc::from([])).is_ok());
}

#[test]
fn dense_lists_and_tables_paint_without_splitting_the_source() {
    let item = "A short explanation with **emphasis**, `code`, and a [link](#end). ".repeat(24);
    let list = format!("- {item}\n").repeat(14);
    let table_row = format!("| Row | {item} |\n");
    // this table fits just below the aggregate budget but cannot fit in
    // the old one. keep its rows individually small.
    let table = format!(
        "| Name | Explanation |\n| --- | --- |\n{}| LastCell | {item} |\n",
        table_row.repeat(59)
    );
    let source = format!("# Dense guide\n\n{list}\n{table}\n# End\n");
    let derived = derive(&source, Arc::from([])).expect("dense lists and tables fit the preview");
    assert_eq!(derived.doc.rows.len(), 14 + 61 + 2);
    assert!(derived.doc.anchor("#end").is_some());

    let (mut rig, _) = with_file("guide.md", &source);
    toggle(&mut rig);
    shown(&mut rig);
    assert!(painted(&mut rig).iter().any(|s| s == "Dense guide"));
    rig.desk()
        .shown_preview_mut()
        .unwrap()
        .view
        .surface_mut()
        .scroll_to(ev_ui::surface::Anchor::Tail);
    rig.nudge();
    rig.settle("the final table row paints", |desk| {
        desk.shown_preview()
            .is_some_and(ev_desk::md_preview::MdPreview::drawn)
    });
    let visible = painted(&mut rig).join(" ");
    assert!(visible.contains("LastCell"), "last table row: {visible}");
}

#[test]
fn images_keep_unicode_table_cells_intact_in_a_large_preview() {
    let source = format!(
        "| Name | Description |\n| --- | --- |\n| x | ![alt](image.png)é |\n{}",
        "| y | short |\n".repeat(128)
    );
    let derived = derive(&source, Arc::from([])).expect("large table fits the preview");
    let row = derived.doc.rows.get(1).expect("first body row");
    let RowBody::Text(block) = &*row.body else {
        panic!("text row")
    };
    let BlockKind::TableRow { cells, .. } = &block.kind else {
        panic!("table row")
    };
    let values: Vec<_> = cells
        .iter()
        .map(|cell| &block.text[cell.start as usize..cell.end as usize])
        .collect();
    assert_eq!(values, ["x", "alté"]);

    let (mut rig, _) = with_file("guide.md", &source);
    toggle(&mut rig);
    shown(&mut rig);
    assert!(painted(&mut rig).iter().any(|s| s == "alté"));
    let stats = rig.desk().shown_preview().unwrap().view.surface().stats();
    assert_eq!(
        stats.prepares_inline, 0,
        "table measures stay off the UI thread"
    );
    assert!(stats.prepares_pool > 0);
}

#[test]
fn oversized_containers_are_refused_before_the_feed_splits_them() {
    let table = format!("| name |\n| --- |\n{}", "| value |\n".repeat(1281));
    let wide = format!("|{}\n|{}\n", " h |".repeat(17), " --- |".repeat(17));
    for (source, reason) in [
        ("- item\n".repeat(1281), "list exceeds 1280 items"),
        (table, "table exceeds 1280 rows or 16 columns"),
        (wide, "table exceeds 1280 rows or 16 columns"),
        (
            "a".repeat(16 * 1024 + 1),
            "a Markdown block exceeds preview complexity limits",
        ),
        (
            format!("```text\n{}\n```", "abcd\n".repeat(3400)),
            "a Markdown block exceeds preview complexity limits",
        ),
        (
            "```mermaid\nflowchart LR\nA --> B\n```\n\n".repeat(501),
            "more than 500 Mermaid diagrams",
        ),
    ] {
        assert_eq!(
            derive(&source, Arc::from([])).err().as_deref(),
            Some(reason)
        );
    }
}

#[test]
fn a_large_diagram_keeps_bounded_source_and_the_following_paragraph() {
    let source = format!(
        "```mermaid\n{}\n```\n\nAfter the diagram.\n",
        "é".repeat(9000)
    );
    let derived = derive(&source, Arc::from([])).expect("source fallback");
    let mut bytes = 0;
    let mut after = false;
    for row in &derived.doc.rows {
        let RowBody::Text(block) = &*row.body else {
            continue;
        };
        match block.kind {
            BlockKind::Code { .. } => bytes += block.text.len(),
            BlockKind::Paragraph => after |= &*block.text == "After the diagram.",
            BlockKind::Diagram { .. } => panic!("an oversized diagram must not reach the renderer"),
            _ => {}
        }
    }
    assert!(bytes <= 8192 && bytes > 0);
    assert!(after);
    assert!(derived.doc.pieces.iter().any(|p| matches!(p, Piece::Notice(s) if s.contains("diagram exceeds 16384 bytes; showing source"))));
    assert!(derived.doc.pieces.iter().any(|p| matches!(p, Piece::Notice(s) if &**s == "Source excerpt. Use Edit for the complete diagram.")));
}

#[test]
fn a_diagram_refused_by_the_preview_budget_copies_its_complete_source() {
    let payload = format!(
        "flowchart LR\n{}%% last line café  ",
        "%% truncated text with enough bytes for the preview budget\n".repeat(320)
    );
    let source = format!("```mermaid\n{payload}\n```\n");
    let (mut rig, _) = with_file("README.md", &source);
    toggle(&mut rig);
    shown(&mut rig);
    rig.click_label("Copy code");
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some(payload.as_str())
    );
}

#[test]
fn a_bounded_diagram_fallback_keeps_an_authored_final_blank_line() {
    let payload = format!("flowchart LR\n%% {}\n", ";".repeat(769));
    let file = format!("```mermaid\n{payload}\n```\n");
    let doc = derive(&file, Arc::from([])).unwrap().doc;
    let row = doc.rows.get(0).unwrap();
    let RowBody::Text(block) = &*row.body else {
        panic!("expected literal code")
    };
    assert!(matches!(block.kind, BlockKind::Code { .. }));
    assert_eq!(block.text.as_ref(), payload);
}

#[test]
fn a_preview_refusal_offers_edit_and_preserves_the_draft() {
    let text = "- item\n".repeat(1281);
    let (mut rig, _bus) = with_file("README.md", &text);
    toggle(&mut rig);
    rig.settle("the refusal is consumed", |desk| {
        desk.shown_preview()
            .is_some_and(|p| p.shown().is_some() && !p.asking())
    });
    rig.pump();
    assert_eq!(
        rig.desk().shown_preview().and_then(|p| p.failed()),
        Some("Preview unavailable: list exceeds 1280 items. Use Edit.")
    );
    rig.click_label("Edit");
    assert!(rig.desk().shown_preview().is_none());
    assert_eq!(
        rig.desk()
            .file_tabs()
            .shown_tab()
            .expect("file")
            .host
            .editor()
            .text(),
        text
    );
}

#[test]
fn a_diagram_fallback_and_accepted_neighbor_are_painted() {
    let text = format!(
        "```mermaid\n{}\n```\n\nThe document continues.\n",
        "A-->B;".repeat(300)
    );
    let (mut rig, _bus) = with_file("README.md", &text);
    toggle(&mut rig);
    shown(&mut rig);
    let words = painted(&mut rig);
    assert!(words.iter().any(|s| s == "The document continues."));
    assert!(
        words
            .iter()
            .any(|s| s.contains("diagram exceeds 768 structural marks; showing source"))
    );
}

#[test]
fn an_accepted_diagrams_source_switch_also_bounds_the_excerpt() {
    fn switch(desk: &ev_desk::app::Desk) -> Option<ev_draw::geom::Point> {
        let preview = desk.shown_preview()?;
        let row = preview.view.surface().shown_rows().next()?;
        let chunk = row.chunk?;
        let mut y = 0.0;
        while y < chunk.size().h {
            let mut x = 0.0;
            while x < chunk.size().w {
                let local = ev_draw::geom::Point::new(x, y);
                if chunk.hit(local) == Some(ev_desk::feed::hit::Hit::Source.id()) {
                    return Some(ev_draw::geom::Point::new(
                        row.rect.x + local.x,
                        row.rect.y + local.y,
                    ));
                }
                x += 4.0;
            }
            y += 4.0;
        }
        None
    }
    let payload = format!(
        "flowchart LR\nA --> B\n{}%% last line",
        "%% comment\n".repeat(150)
    );
    let text = format!("```mermaid\n{payload}\n```\n");
    let (mut rig, _bus) = with_file("README.md", &text);
    toggle(&mut rig);
    shown(&mut rig);
    rig.settle("diagram source switch is painted", |desk| {
        switch(desk).is_some()
    });
    let point = switch(rig.desk()).expect("source switch");
    rig.click(point.x, point.y);
    rig.nudge();
    shown(&mut rig);
    let words = painted(&mut rig);
    assert!(
        words
            .iter()
            .any(|s| s == "Source excerpt. Use Edit for the complete diagram.")
    );
    let source = words
        .iter()
        .find(|s| s.starts_with("flowchart LR"))
        .expect("source");
    assert!(source.lines().count() <= 128);
    rig.click_label("Copy code");
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some(payload.as_str())
    );
}
