//! Every floating surface takes its look from one `Popup`: each popup
//! the window opens (the sidebar's filter and More menus, the strip's
//! view menu, a row's context menu, the notification panel, the palette,
//! the find bar, Home's mention picker)
//! is drawn with the one shadow (16 of blur) and a corner of 8, 12 for
//! the palette; its menu rows are 32 tall and sit 4 inside the surface,
//! their text 8 in.

use crate::common;

use common::{Rig, calm};
use ev_draw::geom::Rect;
use ev_host::{Button, Event, Key, Modifiers, Pointer, PointerKind, code};
use ev_ui::Role;

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.51
}

/// The shadows on screen: the surface's rectangle (the shadow moved back
/// up by its 4) and its corner.
fn surfaces(rig: &Rig) -> Vec<(Rect, f32)> {
    rig.script
        .handler()
        .presenter()
        .0
        .resolved()
        .filter(|(i, _)| i.blur() > 0.0)
        .map(|(i, slot)| {
            assert!(near(i.blur(), 16.0), "one shadow: {}", i.blur());
            // the chunk's coordinates moved by its slot to the window's
            let r = i.rect();
            let [x, y] = slot.offset;
            (
                Rect::new(r.x + x, r.y + y - 4.0, r.w, r.h),
                i.corner_radius(),
            )
        })
        .collect()
}

/// The menu rows on screen.
fn items(rig: &Rig) -> Vec<Rect> {
    let geometry = rig.script.handler().geometry();
    geometry
        .iter()
        .filter(|n| n.role() == Role::MenuItem)
        .map(|n| n.rect())
        .collect()
}

/// Checks the one surface on screen and its rows; `what` names it.
fn check(rig: &Rig, what: &str, corner: f32) {
    let surfaces = surfaces(rig);
    assert_eq!(surfaces.len(), 1, "{what}: one surface, {surfaces:?}");
    let (panel, radius) = surfaces[0];
    assert!(near(radius, corner), "{what}: corner {radius}");
    for row in items(rig) {
        assert!(
            near(row.h, 32.0)
                && near(row.x, panel.x + 4.0)
                && near(row.x + row.w, panel.x + panel.w - 4.0),
            "{what}: the row {row:?} in {panel:?}"
        );
    }
}

fn escape(rig: &mut Rig) {
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
}

fn right_click(rig: &mut Rig, x: f32, y: f32) {
    let at = |kind| {
        Event::Pointer(Pointer {
            kind,
            position: (x, y),
            button: Some(Button::Right),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: ev_host::Time::default(),
        })
    };
    rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, (x, y))));
    rig.pump();
    rig.send(at(PointerKind::Down));
    rig.pump();
    rig.send(at(PointerKind::Up));
    rig.pump();
}

#[test]
fn every_popup_has_the_one_look() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    assert!(surfaces(&rig).is_empty(), "nothing floats at rest");
    rig.click_label("All machines");
    check(&rig, "the machine menu", 8.0);
    // a machine chosen: the menu offers its page, in the same rows
    rig.click_label("alpha");
    rig.click_label("alpha");
    assert!(rig.rect_of("Machine page").is_some(), "the page is offered");
    check(&rig, "the machine menu with its page", 8.0);
    rig.click_label("All machines");
    rig.click_label("All machines");
    rig.click_label("More");
    check(&rig, "More", 8.0);
    rig.click_label("More");
    rig.click_label("Open view");
    check(&rig, "the view menu", 8.0);
    escape(&mut rig);
    let y = common::side_rows::row_line_y(&rig, 0, 0);
    right_click(&mut rig, 120.0, y);
    check(&rig, "the row menu", 8.0);
    escape(&mut rig);
    rig.click_label("Notification center");
    check(&rig, "the notification panel", 8.0);
    rig.click_label("Notification center");
    rig.cmd('k', code::K);
    rig.pump();
    check(&rig, "the palette", 12.0);
    escape(&mut rig);
    rig.cmd('f', code::F);
    check(&rig, "the find bar", 8.0);
    escape(&mut rig);
    rig.cmd('n', code::N);
    rig.type_text("@");
    rig.pump();
    assert!(rig.desk().start_picker().is_some(), "the mention picker");
    assert!(!items(&rig).is_empty(), "the picker lists rows");
    check(&rig, "the mention picker", 8.0);
}

#[test]
fn a_memory_fact_s_move_to_menu_has_the_one_look() {
    use crate::memory_rig::{self, Store, fact};
    let text = "Use the subprocess harness for tool tests.";
    let store = Store {
        facts: vec![fact("m1", ev_protocol::LEVEL_SESSION, text)],
        ..Store::default()
    };
    let (mut rig, _server) = memory_rig::details(store);
    let (x, y, _, h) = rig.rect_of(text).expect("the fact is listed");
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (x + 4.0, y + h / 2.0),
    )));
    rig.pump();
    assert!(surfaces(&rig).is_empty(), "nothing floats over the row");
    rig.click_label("Move to");
    check(&rig, "the Move to menu", 8.0);
    assert!(!items(&rig).is_empty(), "the menu has its levels");
}
