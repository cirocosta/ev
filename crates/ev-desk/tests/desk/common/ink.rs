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

/// Glyph paints after the fixture's opaque backing surface. Unlike a plain
/// bounds search, this discards text hidden underneath a floating panel.
/// Callers resolve `surface` to an opaque color; these fixtures use no opacity.
pub fn glyphs_on_surface(rig: &Rig, bounds: Rect, surface: Paint) -> Vec<Paint> {
    let covers = |r: Rect| {
        r.x <= bounds.x
            && r.y <= bounds.y
            && r.x + r.w >= bounds.x + bounds.w
            && r.y + r.h >= bounds.y + bounds.h
    };
    let mut backing = false;
    let mut paints = Vec::new();
    for (instance, slot) in rig.script.handler().presenter().0.resolved() {
        let local = instance.rect();
        let rect = Rect::new(
            local.x + slot.offset[0],
            local.y + slot.offset[1],
            local.w,
            local.h,
        );
        let clip = Rect::new(slot.clip[0], slot.clip[1], slot.clip[2], slot.clip[3]);
        if instance.glyph_slot().is_none()
            && instance.fill_paint() == surface
            && covers(rect)
            && (clip.w <= 0.0 || clip.h <= 0.0 || covers(clip))
        {
            assert_eq!(slot.opacity, 1.0, "fixture backing opacity");
            backing = true;
            paints.clear();
        }
        if backing
            && instance.glyph_slot().is_some()
            && rect.x >= bounds.x - 1.0
            && rect.y >= bounds.y - 1.0
            && rect.x + rect.w <= bounds.x + bounds.w + 1.0
            && rect.y + rect.h <= bounds.y + bounds.h + 1.0
        {
            assert_eq!(slot.opacity, 1.0, "fixture text opacity");
            paints.push(instance.fill_paint());
        }
    }
    assert!(backing, "fixture surface must back the text at {bounds:?}");
    paints
}
