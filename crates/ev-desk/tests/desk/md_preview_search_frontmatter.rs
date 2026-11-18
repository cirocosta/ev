//! Front-matter pieces precede feed rows. Search uses feed indices to
//! choose its first match, then stable row IDs to reveal/highlight it.

use std::fmt::Write as _;

use crate::common::{Rig, rest::assert_rests};
use crate::md_preview::{painted, shown, toggle, with_file};
use ev_desk::md_preview::PreviewRow;
use ev_host::code;
use ev_ui::surface::RowList as _;

const FIELDS: usize = 32;
const BODY_LINE: usize = FIELDS + 2;

fn source() -> String {
    let mut text = String::from("---\n");
    for n in 0..FIELDS {
        writeln!(text, "field{n}: value{n}").expect("string");
    }
    text.push_str("---\n");
    for n in 0..180 {
        let word = if [40, 80, 120].contains(&n) {
            "needle"
        } else {
            "ordinary"
        };
        writeln!(text, "{word} paragraph {n}.\n").expect("string");
    }
    text
}

fn scan(rig: &mut Rig) {
    rig.cmd('f', code::F);
    rig.type_text("needle");
    rig.settle("three body matches are current", |desk| {
        desk.shown_preview_mut()
            .and_then(|p| p.search())
            .is_some_and(|s| !s.scanning() && !s.is_stale() && s.set().len() == 3)
    });
    rig.pump();
}

fn assert_monotonic_mapping(rig: &mut Rig) {
    let preview = rig.desk().shown_preview().expect("preview");
    let mut previous = None;
    for (feed, row) in preview.document().rows.iter().enumerate() {
        let piece = preview
            .view
            .surface()
            .row_index(row.id.0)
            .expect("installed feed row");
        assert!(matches!(preview.document().pieces[piece],
            ev_live::row::document::Piece::Row(at) if at as usize == feed));
        assert!(previous.is_none_or(|before| before < piece));
        previous = Some(piece);
    }
}

fn assert_match(rig: &mut Rig, number: usize, feed_index: usize) {
    let preview = rig.desk().shown_preview_mut().expect("preview");
    let search = preview.search().expect("find");
    assert_eq!(search.current(), Some(number));
    let found = search.set().get(number).expect("match").clone();
    assert_eq!(found.index as usize, feed_index);
    let piece = preview.list().piece_of_row(feed_index).expect("body piece");
    assert_eq!(piece, FIELDS + feed_index);
    assert_eq!(
        preview.document().lines[piece] as usize,
        BODY_LINE + feed_index * 2
    );
    // reveal takes this ID, not either index; the two models share it
    assert_eq!(preview.document().ids[piece], found.row);
    assert_eq!(preview.view.surface().row_index(found.row), Some(piece));
    assert!(
        preview
            .view
            .surface()
            .shown_rows()
            .any(|row| row.id == found.row && row.chunk.is_some()),
        "the selected body's piece is visible and prepared"
    );
    let Some(PreviewRow::Feed(row, _)) = preview.list().get(piece) else {
        panic!("body row")
    };
    assert!(
        row.found()
            .expect("match highlighting")
            .ranges()
            .any(|(_, current)| current)
    );
    assert!(
        painted(rig)
            .iter()
            .any(|s| s == &format!("needle paragraph {feed_index}."))
    );
}

#[test]
fn find_starts_from_the_scrolled_body_row_after_frontmatter_fields() {
    let (mut rig, _bus) = with_file("README.md", &source());
    toggle(&mut rig);
    shown(&mut rig);
    assert_monotonic_mapping(&mut rig);
    rig.desk()
        .shown_preview_mut()
        .expect("preview")
        .show_line(u32::try_from(BODY_LINE + 160).expect("fixture line"));
    rig.nudge();
    assert_eq!(
        rig.desk()
            .shown_preview()
            .expect("preview")
            .view
            .layout()
            .expect("layout")
            .rows_in_view
            .start,
        FIELDS + 80
    );
    scan(&mut rig);
    assert_match(&mut rig, 1, 80);
    rig.enter(false);
    assert_match(&mut rig, 2, 120);
    rig.enter(true);
    assert_match(&mut rig, 1, 80);
    rig.enter(true);
    assert_match(&mut rig, 0, 40);
    assert_rests(&mut rig, "front-matter search navigation");
}

#[test]
fn next_and_previous_reveal_body_ids_independently_of_frontmatter_piece_indices() {
    let (mut rig, _bus) = with_file("README.md", &source());
    toggle(&mut rig);
    shown(&mut rig);
    scan(&mut rig);
    for (number, row, direction) in [
        (0, 40, None),
        (1, 80, Some(false)),
        (2, 120, Some(false)),
        (1, 80, Some(true)),
        (0, 40, Some(true)),
    ] {
        if let Some(previous) = direction {
            rig.enter(previous);
        }
        assert_match(&mut rig, number, row);
    }
    assert_rests(&mut rig, "body ID reveals with metadata before them");
}

#[test]
fn find_at_an_own_notice_starts_with_the_following_feed_row() {
    use ev_live::row::document::Piece;
    let metadata = source()
        .split_once("ordinary paragraph 0")
        .expect("metadata")
        .0
        .to_owned();
    let mut text = metadata;
    text.push_str("needle earlier\n\n");
    for n in 0..50 {
        writeln!(text, "ordinary before {n}\n").expect("string");
    }
    writeln!(text, "```mermaid\n{}\n```\n", "A-->B;".repeat(300)).expect("string");
    text.push_str("needle after fallback\n\n");
    for n in 0..60 {
        writeln!(text, "ordinary after {n}\n").expect("string");
    }
    text.push_str("needle later\n");
    let (mut rig, _bus) = with_file("README.md", &text);
    toggle(&mut rig);
    shown(&mut rig);
    assert_monotonic_mapping(&mut rig);
    let preview = rig.desk().shown_preview_mut().expect("preview");
    let notice = preview
        .document()
        .pieces
        .iter()
        .position(|p| matches!(p, Piece::Notice(_)))
        .expect("fallback notice");
    let id = preview.document().ids[notice];
    preview
        .view
        .surface_mut()
        .scroll_to(ev_ui::surface::Anchor::Row { id, offset: 0.0 });
    rig.nudge();
    assert_eq!(
        rig.desk()
            .shown_preview()
            .expect("preview")
            .view
            .layout()
            .expect("layout")
            .rows_in_view
            .start,
        notice
    );
    scan(&mut rig);
    assert_eq!(
        rig.desk()
            .shown_preview_mut()
            .expect("preview")
            .search()
            .expect("search")
            .current(),
        Some(1)
    );
    assert!(
        painted(&mut rig)
            .iter()
            .any(|s| s == "needle after fallback")
    );
}
