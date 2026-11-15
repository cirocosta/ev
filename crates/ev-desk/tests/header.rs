//! The status line above the feed: a long title is cut with an ellipsis
//! and never runs into the texts at its right.

mod common;

use common::{Rig, journal_titled};

/// The x of the right edge of the glyphs drawn inside `rect`, in order,
/// with the atlas slot of each.
fn glyphs_in(rig: &Rig, rect: ev_draw::geom::Rect) -> Vec<(f32, u32)> {
    let mut found: Vec<(f32, u32, f32)> = rig
        .script
        .handler()
        .presenter()
        .0
        .resolved()
        .filter_map(|(instance, _)| {
            let slot = instance.glyph_slot()?;
            let r = instance.rect();
            // the header's own glyphs: inside its row, not in the tab bar
            (r.y >= rect.y - 1.0
                && r.y + r.h <= rect.y + rect.h + 1.0
                && r.x >= rect.x - 1.0
                && r.x < rect.x + rect.w + 40.0)
                .then_some((r.x + r.w, slot.0, r.x))
        })
        .collect();
    found.sort_by(|a, b| a.2.total_cmp(&b.2));
    found
        .into_iter()
        .map(|(right, slot, _)| (right, slot))
        .collect()
}

#[test]
fn a_long_title_ends_in_an_ellipsis_and_stays_clear_of_what_follows_at_every_width() {
    let title = "a".repeat(300);
    let mut rig = Rig::with_journal(&journal_titled("", &[(&title, "answer")]));
    for width in [600.0, 900.0, 1400.0] {
        rig.script.resize(rig.window, (width, 800.0), 2.0);
        rig.pump();
        let (title_rect, meta_rect) = {
            let geometry = rig.script.handler().geometry();
            let find = |pick: &dyn Fn(&str) -> bool| {
                (0..geometry.len())
                    .filter_map(|i| geometry.node(i))
                    .find(|n| pick(n.label()) && n.rect().y > 40.0)
                    .map(|n| n.rect())
            };
            (
                // the session is called after its first prompt
                find(&|l| l.starts_with("aaaa") && !l.contains("alpha"))
                    .expect("the title keeps its whole text as its label"),
                find(&|l| l.starts_with("alpha")).expect("the machine and model"),
            )
        };
        assert!(
            title_rect.x + title_rect.w <= meta_rect.x + 0.5,
            "{width}: the title ({title_rect:?}) overlaps the meta text ({meta_rect:?})"
        );
        let drawn = glyphs_in(&rig, title_rect);
        let inside: Vec<_> = drawn
            .iter()
            .filter(|(right, _)| *right <= title_rect.x + title_rect.w + 0.5)
            .collect();
        assert!(!inside.is_empty(), "{width}: at least the ellipsis shows");
        assert!(inside.len() < 300, "{width}: the title is cut");
        if inside.len() < 3 {
            // a window so narrow that the sidebar and the texts leave the
            // title room for the ellipsis alone
            assert!(title_rect.w < 40.0, "{width}: {title_rect:?}");
            continue;
        }
        // the text is all `a`: the last glyph that differs is the ellipsis
        let (last, first) = (inside[inside.len() - 1], inside[0]);
        assert_ne!(last.1, first.1, "{width}: the cut ends in an ellipsis");
        assert!(
            inside[..inside.len() - 1].iter().all(|g| g.1 == first.1),
            "{width}: only the end differs"
        );
    }
}
