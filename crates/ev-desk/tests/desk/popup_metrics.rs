//! Every floating surface takes its look from one `Popup`: each popup
//! the window opens (the sidebar's filter and More menus, the strip's
//! view menu, a row's context menu, the notification panel, the palette)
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
}
