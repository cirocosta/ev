//! A filter trigger of the sidebar has no fill at rest.

use crate::common::{Rig, calm};
use ev_draw::color::{Paint, Rgba};

#[test]
fn the_all_machines_trigger_has_no_fill_until_the_pointer_is_over_it() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let (x, y, w, h) = rig.rect_of("All machines").expect("the trigger");
    let filled = |rig: &Rig| {
        rig.script
            .handler()
            .presenter()
            .0
            .resolved()
            .map(|(instance, _)| instance)
            .filter(|i| i.glyph_slot().is_none())
            .filter(|i| i.fill_paint() != Paint::Literal(Rgba::TRANSPARENT))
            .any(|i| {
                let at = i.rect();
                (at.x - x).abs() < 0.6
                    && (at.y - y).abs() < 0.6
                    && (at.w - w).abs() < 0.6
                    && (at.h - h).abs() < 0.6
            })
    };
    assert!(!filled(&rig), "no fill at rest");
}
