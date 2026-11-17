//! Text that is the only place an instruction appears reads in the
//! second ink (4.5:1), not the faint one: the placeholders of the fields.

use crate::common;

use common::{Rig, calm};
use ev_desk::theme::role;
use ev_draw::color::Paint;
use ev_draw::geom::Rect;

/// The paints of the glyphs drawn inside the node with this label.
fn ink_in(rig: &Rig, label: &str) -> Vec<Paint> {
    let (left, top, width, height) = rig.rect_of(label).unwrap_or_else(|| panic!("no {label}"));
    let bounds = Rect::new(left, top, width, height);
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

#[test]
fn the_sidebar_search_placeholder_is_the_second_ink() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let ink = ink_in(&rig, "Search sessions");
    assert!(!ink.is_empty(), "the placeholder is drawn");
    assert!(
        ink.iter().all(|p| *p == Paint::indexed(role::TEXT_2)),
        "{ink:?}"
    );
}

#[test]
fn the_composer_placeholder_is_the_second_ink() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let key = rig.desk().sidebar().key_at(0).expect("a session");
    rig.desk().open_session(&key);
    rig.ready();
    let label = [
        "Send a message, or / for commands",
        "Steer the running turn, or / for commands",
    ]
    .into_iter()
    .find(|l| rig.rect_of(l).is_some())
    .expect("the composer's field");
    let ink = ink_in(&rig, label);
    assert!(!ink.is_empty(), "the placeholder is drawn");
    assert!(
        ink.iter().all(|p| *p == Paint::indexed(role::TEXT_2)),
        "{ink:?}"
    );
}
