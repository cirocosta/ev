//! The view menu follows the strip's plus without clipping at the window edge.

use crate::common;

use common::{Rig, calm};

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.51
}

#[test]
fn the_view_menu_aligns_to_the_plus_and_stays_inside_the_window() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    for width in [Rig::window_size().0, 900.0] {
        rig.resize(width, Rig::window_size().1);
        let button = rig.center_of("Open view").unwrap();
        rig.click_label("Open view");
        let panel = rig
            .script
            .handler()
            .presenter()
            .0
            .resolved()
            .filter(|(i, _)| i.blur() > 0.0)
            .map(|(i, slot)| {
                let r = i.rect();
                (r.x + slot.offset[0], r.w)
            })
            .next()
            .expect("the menu's shadow");
        let right = panel.0 + panel.1;
        assert!(
            near(right, (button.x + 14.0).min(width - 8.0)),
            "the menu ends at {right} in a window {width} wide"
        );
        rig.key(
            ev_host::Key::Escape,
            ev_host::Modifiers::NONE,
            ev_host::code::ESCAPE,
        );
    }
}
