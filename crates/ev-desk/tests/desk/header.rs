//! A tab's title: a long one is cut with an ellipsis and never runs into
//! the close button at its right.

use crate::common;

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
        .filter_map(|(instance, at)| {
            let slot = instance.glyph_slot()?;
            let mut r = instance.rect();
            r.x += at.offset[0];
            r.y += at.offset[1];
            // the tab's own glyphs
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
fn a_long_tab_title_ends_in_an_ellipsis_and_stays_clear_of_the_close_button() {
    let title = "a".repeat(300);
    let mut rig = Rig::with_journal(&journal_titled("", &[(&title, "answer")]));
    for width in [700.0, 1400.0] {
        rig.script.resize(rig.window, (width, 800.0), 2.0);
        rig.pump();
        let (tab, close) = {
            let geometry = rig.script.handler().geometry();
            let find = |pick: &dyn Fn(&str) -> bool| {
                (0..geometry.len())
                    .filter_map(|i| geometry.node(i))
                    .find(|n| pick(n.label()) && n.rect().y < 36.0)
                    .map(|n| n.rect())
            };
            (
                // the session is called after its first prompt
                find(&|l| l.starts_with("aaaa")).expect("the tab"),
                find(&|l| l == "Close Tab").expect("the selected tab's close button"),
            )
        };
        assert!(
            tab.x + tab.w >= close.x + close.w,
            "{width}: the close button ({close:?}) is inside the tab ({tab:?})"
        );
        let drawn = glyphs_in(&rig, tab);
        let inside: Vec<_> = drawn
            .iter()
            .filter(|(right, _)| *right <= close.x)
            .collect();
        assert!(inside.len() > 3, "{width}: the title shows");
        assert!(inside.len() < 300, "{width}: the title is cut");
        // the text is all `a`, at whatever sub-pixel its pen lands on (the
        // atlas keeps a slot for each): the last glyph, the ellipsis, is
        // the only one of a slot no `a` has
        let (last, rest) = inside.split_last().expect("glyphs");
        assert!(
            rest.iter().all(|g| g.1 != last.1),
            "{width}: the cut ends in an ellipsis and only the end differs"
        );
        assert!(
            rest.windows(2).all(|w| w[0].0 < w[1].0),
            "{width}: the glyphs run left to right"
        );
    }
}
