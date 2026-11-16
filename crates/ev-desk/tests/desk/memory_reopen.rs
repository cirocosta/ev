//! A reopened panel takes the new watch's facts even at the old slot
//! generation, and renders its new inline styles at the same row count.

use crate::common::{ink, memory_cache};
use ev_desk::theme::role;

fn glyphs(rig: &crate::common::Rig, bounds: ev_draw::geom::Rect) -> Vec<u32> {
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .filter_map(|(instance, slot)| {
            let rect = instance.rect();
            let at = ev_draw::geom::Point::new(rect.x + slot.offset[0], rect.y + slot.offset[1]);
            (bounds.contains(at) && rect.w > 0.0)
                .then(|| instance.glyph_slot().map(|glyph| glyph.0))
                .flatten()
        })
        .collect()
}

#[test]
fn a_panel_reopened_after_the_facts_changed_shows_the_new_ones() {
    let (mut rig, server, initial) = memory_cache::details_held();
    let old = memory_cache::listed(
        &mut rig,
        initial,
        vec![memory_cache::fact("a", "The guide.")],
    );
    let (x, y, w, h) = rig.rect_of("The guide.").expect("the old fact");
    let plain = ev_draw::geom::Rect::new(x, y, w, h);
    assert!(
        ink::all_in(&rig, plain, role::TEXT),
        "the old glyphs are plain"
    );
    let old_glyphs = glyphs(&rig, plain);
    assert_ne!(old_glyphs, [] as [u32; 0]);
    rig.desk().toggle_details();
    rig.nudge();
    assert!(
        rig.desk().memory_panel_slot().is_none(),
        "leaving drops the watch"
    );
    rig.desk().show_details();
    rig.nudge();
    let initial = server.listing();
    memory_cache::prime(&mut rig);
    let marked = "**The guide.**";
    let new = memory_cache::listed(&mut rig, initial, vec![memory_cache::fact("a", marked)]);
    assert_eq!(new, old, "the two watches ended at the same generation");
    assert!(rig.rect_of(marked).is_some(), "the new fact was taken");
    let (x, y, w, h) = rig
        .rect_of("The guide.")
        .expect("the new fact's visible words");
    let new_glyphs = glyphs(&rig, ev_draw::geom::Rect::new(x, y, w, h));
    assert_eq!(
        new_glyphs.len(),
        old_glyphs.len(),
        "the same words were drawn"
    );
    // FixedShaper encodes weight in FontId, and the atlas keys include
    // that font: the drawn bold glyphs must differ from the old plain
    // glyphs even though their text and fixed metrics are identical
    assert!(
        old_glyphs
            .iter()
            .zip(&new_glyphs)
            .all(|(old, new)| old != new),
        "the new span cache paints every glyph in bold"
    );
}
