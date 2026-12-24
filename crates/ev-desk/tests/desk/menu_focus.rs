//! A menu item and Settings' navigation show the keyboard as the
//! `fill_2` row, not as a ring.

use crate::common;

use common::{Rig, calm};
use ev_desk::theme::role;
use ev_draw::color::Paint;
use ev_draw::geom::Rect;
use ev_host::{Key, Modifiers};

/// The rows of `slot` in the draw list that are `height` tall.
fn rows(rig: &Rig, slot: u8, height: f32) -> Vec<Rect> {
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .map(|(instance, _)| instance)
        .filter(|i| i.fill_paint() == Paint::indexed(slot) && i.glyph_slot().is_none())
        .map(|i| i.rect())
        .filter(|r| (r.h - height).abs() < 0.6 && r.w >= 100.0)
        .collect()
}

fn rings(rig: &Rig) -> usize {
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .map(|(instance, _)| instance)
        .filter(|i| {
            i.border_width() > 0.0 && i.border_paint() == Paint::indexed(ev_ui::slot::FOCUS)
        })
        .count()
}

/// Presses Tab until `done` holds, at most `most` times.
fn tab_until(rig: &mut Rig, most: usize, done: impl Fn(&Rig) -> bool) -> bool {
    for _ in 0..most {
        rig.key(Key::Tab, Modifiers::NONE, 0);
        if done(rig) {
            return true;
        }
    }
    false
}

#[test]
fn tab_to_a_settings_navigation_row_fills_it_and_draws_no_ring() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    rig.desk().set_settings_open(true);
    rig.nudge();
    // General is the page's tab: one fill_2 row of 32 points
    assert_eq!(rows(&rig, role::FILL_2, 32.0).len(), 1);
    let reached = tab_until(&mut rig, 40, |rig| rows(rig, role::FILL_2, 32.0).len() == 2);
    assert!(reached, "Tab reached another navigation row");
    assert_eq!(rings(&rig), 0, "and no ring");
}

#[test]
fn tab_to_a_menu_item_fills_it_and_draws_no_ring() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    rig.click_label("Filter sessions");
    rig.nudge();
    assert_eq!(
        rows(&rig, role::FILL_2, 32.0).len(),
        0,
        "no item has it yet"
    );
    let reached = tab_until(&mut rig, 12, |rig| rows(rig, role::FILL_2, 32.0).len() == 1);
    assert!(reached, "Tab reached an item of the menu");
    assert_eq!(rings(&rig), 0, "and no ring");
}
