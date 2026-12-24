//! Search paints its matches in the reader's own messages as in answers:
//! a background under each match, and a stronger one under the current.

use std::sync::Arc;

use ev_desk::feed::search::{Look, Match, MatchSet};
use ev_desk::feed::{FeedList, FeedPrepare, Folds};
use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::chunk::ChunkBuilder;
use ev_draw::geom::Scale;
use ev_draw::text::{FixedShaper, ShapeCache};
use ev_live::row::model::Role;
use ev_live::{Fold, RowBody};
use ev_ui::surface::{Prepare, PrepareCx, RowList};

/// The rectangles in a chunk's background layer that are as tall as a text
/// line and narrower than a bubble: what a match background is.
fn match_rects(role: Role, src: &str, ranges: &[(u32, u32)], current: Option<usize>) -> usize {
    let heap = Arc::new(HeapBlocks::new());
    // put the bubble tint and each match in separate arena blocks.
    let arena = Arena::new(heap.clone(), 1);
    let atlas = Atlas::default();
    let prepare = FeedPrepare::new(
        ev_desk::theme::Styles::new(&FixedShaper),
        Arc::new(ShapeCache::new(1 << 24)),
    );
    let parsed = ev_live::row::internals::parse(src, role);
    let rows: ev_live::Tree<ev_live::Row> = parsed
        .blocks
        .into_iter()
        .enumerate()
        .map(|(n, block)| ev_live::Row {
            id: ev_live::RowId(n as u64 + 1),
            rev: 1,
            depth: 1,
            fold: Fold::None,
            body: Arc::new(RowBody::Text(block)),
        })
        .collect();
    let list = FeedList::new(rows, Arc::new(Folds::default()));
    let row = list.get(0).expect("a row");
    let look = Look {
        set: Arc::new(MatchSet::new(
            ranges
                .iter()
                .map(|&(a, b)| Match {
                    row: 1,
                    index: 0,
                    range: a..b,
                })
                .collect(),
            false,
            &MatchSet::default(),
        )),
        current,
    };
    let row = row.found_in(&look);
    let mut builder = ChunkBuilder::new();
    let mut cx = PrepareCx {
        builder: &mut builder,
        shaper: &FixedShaper,
        atlas: &atlas,
        arena: &arena,
        scale: Scale(1.0),
        width: 780.0,
    };
    let prepared = prepare.prepare(&row, &mut cx);
    let back: Vec<_> = prepared
        .chunk
        .back_ranges()
        .flat_map(|range| heap.read(range))
        .collect();
    let matches: Vec<usize> = (0..back.len())
        .filter(|&i| back[i].rect().h >= 16.0 && back[i].rect().w < 200.0)
        .collect();
    // a bubble's tint is a wide quad: a match under it would not show
    if let Some(bubble) = (0..back.len()).find(|&i| back[i].rect().w >= 200.0) {
        for at in &matches {
            assert!(*at > bubble, "a match is drawn under the bubble's tint");
        }
    }
    matches.len()
}

#[test]
fn matches_in_a_prompt_bubble_are_painted() {
    let src = "please explain the docstring and the other docstring";
    let none = match_rects(Role::User, src, &[], None);
    let both = match_rects(Role::User, src, &[(19, 28), (43, 52)], Some(1));
    assert_eq!(both, none + 2, "a background under each match");
}

#[test]
fn matches_in_an_answer_are_painted_as_a_control() {
    let src = "please explain the docstring and the other docstring";
    let none = match_rects(Role::Answer, src, &[], None);
    let both = match_rects(Role::Answer, src, &[(19, 28), (43, 52)], Some(1));
    assert_eq!(both, none + 2);
}

#[test]
fn two_matches_of_one_line_differ_when_one_is_the_current() {
    use ev_desk::theme::slots;
    use ev_draw::color::Paint;
    use ev_draw::text::{StyleRun, TextStyle};
    // the helper every row kind marks its text with, tool output included
    let style = TextStyle {
        font: ev_draw::text::FontId(0),
        size: 12.0,
        line_height: 18.0,
        paint: Paint::indexed(ev_ui::slot::TEXT),
        underline: false,
        strike: false,
        background: None,
    };
    let runs = vec![StyleRun { len: 20, style }];
    let marked = ev_desk::feed::paint::mark_ranges(runs, 0, &[(2..5, false), (10..13, true)]);
    let backgrounds: Vec<_> = marked.iter().filter_map(|r| r.style.background).collect();
    assert_eq!(backgrounds.len(), 2, "{marked:?}");
    assert_eq!(backgrounds[0], Paint::indexed(slots::MATCH));
    assert_eq!(backgrounds[1], Paint::indexed(slots::MATCH_CURRENT));
    assert_ne!(backgrounds[0], backgrounds[1]);
}
