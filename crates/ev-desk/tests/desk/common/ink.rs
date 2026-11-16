//! What ink the window drew a node's words in.

use ev_draw::color::Paint;
use ev_draw::geom::Rect;

use super::Rig;

/// The paints of the glyphs drawn inside `bounds`.
pub fn glyphs_in(rig: &Rig, bounds: Rect) -> Vec<Paint> {
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .filter(|(i, _)| i.glyph_slot().is_some())
        .filter(|(i, at)| {
            // a unit's own coordinates: add where it sits in the window
            let rect = i.rect();
            let (x0, y0) = (rect.x + at.offset[0], rect.y + at.offset[1]);
            x0 >= bounds.x - 1.0
                && y0 >= bounds.y - 1.0
                && x0 + rect.w <= bounds.x + bounds.w + 1.0
                && y0 + rect.h <= bounds.y + bounds.h + 1.0
        })
        .map(|(i, _)| i.fill_paint())
        .collect()
}

/// Whether every glyph inside `bounds` is in palette slot `slot`, and
/// there is one.
pub fn all_in(rig: &Rig, bounds: Rect, slot: u8) -> bool {
    let paints = glyphs_in(rig, bounds);
    !paints.is_empty() && paints.iter().all(|p| *p == Paint::indexed(slot))
}
