//! Lists show the keyboard as a fill (`fill_2`), never as a ring: the
//! sidebar's session list and the palette. Read back from the draw list.

use crate::common;

use common::{Rig, calm};
use ev_desk::theme::role;
use ev_draw::color::Paint;
use ev_draw::geom::Rect;
use ev_host::{Key, Modifiers, code};

/// The rectangles drawn in `slot` at full alpha that are wide and tall
/// enough to be a row, inside `within`.
fn rows(rig: &Rig, slot: u8, within: Rect) -> Vec<Rect> {
    let mut found: Vec<Rect> = rig
        .script
        .handler()
        .presenter()
        .0
        .resolved()
        .map(|(instance, _)| instance)
        .filter(|i| i.fill_paint() == Paint::indexed(slot) && i.glyph_slot().is_none())
        .map(|i| i.rect())
        .filter(|r| {
            r.w >= 100.0
                // a row of a list, not a 28-point tab pill of the strip
                && r.h >= 30.0
                && r.x >= within.x
                && r.x + r.w <= within.x + within.w + 1.0
                && r.y >= within.y
                && r.y + r.h <= within.y + within.h + 1.0
        })
        .collect();
    found.sort_by(|a, b| a.y.total_cmp(&b.y));
    found
}

const SIDEBAR: Rect = Rect::new(0.0, 0.0, 330.0, 2000.0);
const WINDOW: Rect = Rect::new(0.0, 0.0, 3000.0, 3000.0);

#[test]
fn down_in_the_sidebar_moves_a_visible_row_fill() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    assert!(
        rows(&rig, role::FILL_2, SIDEBAR).is_empty(),
        "no row fill yet"
    );
    rig.desk().sidebar().focus();
    rig.nudge();
    let first = rows(&rig, role::FILL_2, SIDEBAR);
    assert_eq!(first.len(), 1, "the row under the cursor: {first:?}");
    rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    let second = rows(&rig, role::FILL_2, SIDEBAR);
    assert_eq!(second.len(), 1, "{second:?}");
    assert!(
        second[0].y > first[0].y + 20.0,
        "the fill moved down: {first:?} then {second:?}"
    );
    // a keyboard cursor is not a ring
    let rings = rig
        .script
        .handler()
        .presenter()
        .0
        .resolved()
        .map(|(instance, _)| instance)
        .filter(|i| {
            i.border_width() > 0.0 && i.border_paint() == Paint::indexed(ev_ui::slot::FOCUS)
        })
        .count();
    assert_eq!(rings, 0, "no ring on a row");
}

#[test]
fn the_cursor_on_the_selected_row_is_one_step_stronger_than_selected() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let key = rig.desk().sidebar().key_at(0).expect("a session");
    rig.desk().open_session(&key);
    rig.ready();
    rig.nudge();
    // the open session's row is selected: fill_2 under it
    let selected = rows(&rig, role::FILL_2, SIDEBAR);
    assert_eq!(selected.len(), 1, "{selected:?}");
    // the cursor starts on that row: the row takes fill_3 and nothing
    // else, so it differs from a selected row and from a stacked one
    rig.desk().sidebar().focus();
    rig.nudge();
    let on = rows(&rig, role::FILL_3, SIDEBAR);
    assert_eq!(on.len(), 1, "fill_3 under the cursor: {on:?}");
    assert!(
        (on[0].y - selected[0].y).abs() < 1.0,
        "on the selected row: {on:?} {selected:?}"
    );
    assert_eq!(
        rows(&rig, role::FILL_2, SIDEBAR).len(),
        0,
        "the selected fill is not stacked under it"
    );
    // one step down: the new row takes fill_2, the selected row its own
    rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    assert_eq!(rows(&rig, role::FILL_2, SIDEBAR).len(), 2);
    assert_eq!(rows(&rig, role::FILL_3, SIDEBAR).len(), 0);
}

#[test]
fn down_in_the_palette_moves_a_visible_row_fill() {
    // no session is open, so the sidebar selects no row
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    rig.cmd('k', code::K);
    assert!(rig.desk().palette().is_some());
    let panel = |rig: &Rig| rows(rig, role::FILL_2, WINDOW);
    let first = panel(&rig);
    assert_eq!(first.len(), 1, "the selected palette row: {first:?}");
    rig.key(Key::Down, Modifiers::NONE, 0);
    let second = panel(&rig);
    assert_eq!(second.len(), 1, "{second:?}");
    assert!(second[0].y > first[0].y + 10.0, "{first:?} then {second:?}");
}

#[test]
fn no_ring_is_drawn_around_a_whole_surface_the_feed_the_editor_the_files_tree() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    let key = rig.desk().sidebar().key_at(0).expect("a session");
    rig.desk().open_session(&key);
    rig.ready();
    let rings = |rig: &Rig| {
        rig.script
            .handler()
            .presenter()
            .0
            .resolved()
            .map(|(instance, _)| instance)
            .filter(|i| {
                i.border_width() > 0.0
                    && i.border_paint() == Paint::indexed(ev_ui::slot::FOCUS)
                    && i.rect().w > 400.0
                    && i.rect().h > 300.0
            })
            .count()
    };
    // the keyboard in the feed after a click on it
    rig.click(700.0, 300.0);
    rig.pump();
    assert_eq!(rings(&rig), 0, "the feed");
    // and in the Files tree, which a view takes the keyboard into
    rig.desk().open_files_view();
    rig.nudge();
    rig.pump();
    assert_eq!(rings(&rig), 0, "the Files tree");
}
