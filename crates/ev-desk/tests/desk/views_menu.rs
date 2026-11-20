//! The view menu: the strip's "+" lists the views a session can open.

use crate::common;

use common::{Rig, journal_titled};

fn rig() -> Rig {
    Rig::with_journal(&journal_titled("A named session", &[("hi", "hello")]))
}

fn shown(rig: &Rig, label: &str) -> bool {
    rig.center_of(label).is_some()
}

#[test]
fn the_plus_opens_a_menu_and_a_row_opens_its_view() {
    let mut rig = rig();
    assert!(!shown(&rig, "Details"), "closed: no rows");
    rig.click_label("Open view");
    // the menu is placed in the frame after the one that opens it
    rig.pump();
    assert!(shown(&rig, "Files") && shown(&rig, "Details") && shown(&rig, "Terminal"));
    rig.click_label("Details");
    let serial = rig.desk().views().shown.expect("a view is on screen");
    assert!(matches!(
        rig.desk().views().get(serial).map(|v| &v.body),
        Some(ev_desk::views::Body::Details)
    ));
    // the menu closed with the pick: its rows are gone, the tab remains
    rig.pump();
    assert_eq!(rig.desk().views().len(), 1);
}

#[test]
fn escape_and_a_second_press_on_the_plus_close_it() {
    let mut rig = rig();
    rig.click_label("Open view");
    // the menu is placed in the frame after the one that opens it
    rig.pump();
    assert!(shown(&rig, "Files"));
    rig.key(
        ev_host::Key::Escape,
        ev_host::Modifiers::NONE,
        ev_host::code::ESCAPE,
    );
    rig.pump();
    assert!(!shown(&rig, "Terminal"), "Escape closes it");
    rig.click_label("Open view");
    // the menu is placed in the frame after the one that opens it
    rig.pump();
    assert!(shown(&rig, "Terminal"));
    rig.click_label("Open view");
    // the menu is placed in the frame after the one that opens it
    rig.pump();
    rig.pump();
    assert!(!shown(&rig, "Terminal"), "the plus again closes it");
}

fn press(rig: &mut Rig, key: ev_host::Key, hardware: u16) {
    rig.key(key, ev_host::Modifiers::NONE, hardware);
    rig.pump();
}

#[test]
fn down_and_return_pick_a_row_of_the_menu() {
    let mut rig = rig();
    rig.click_label("Open view");
    rig.pump();
    press(&mut rig, ev_host::Key::Down, ev_host::code::ARROW_DOWN);
    press(&mut rig, ev_host::Key::Enter, ev_host::code::RETURN);
    let serial = rig.desk().views().shown.expect("a view is on screen");
    assert!(
        matches!(
            rig.desk().views().get(serial).map(|v| &v.body),
            Some(ev_desk::views::Body::Details)
        ),
        "the second row, Details"
    );
    // the keyboard is in the view: Return does not open the menu again
    press(&mut rig, ev_host::Key::Enter, ev_host::code::RETURN);
    assert!(!shown(&rig, "Terminal"), "the menu is not open");
}

#[test]
fn escape_gives_the_keyboard_back_to_the_box() {
    let mut rig = rig();
    rig.cmd('l', ev_host::code::L);
    rig.type_text("a");
    rig.click_label("Open view");
    rig.pump();
    press(&mut rig, ev_host::Key::Escape, ev_host::code::ESCAPE);
    assert!(!shown(&rig, "Terminal"));
    rig.type_text("b");
    let text = rig
        .desk()
        .feed()
        .expect("a feed")
        .composer
        .field
        .text()
        .to_owned();
    assert_eq!(text, "ab", "typing goes on where it was");
}

fn right_click(rig: &mut Rig, x: f32, y: f32) {
    use ev_host::{Button, Event, Modifiers, Pointer, PointerKind};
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
fn a_right_click_on_a_tab_names_it_in_full_and_offers_close() {
    let mut rig = rig();
    right_click(&mut rig, 300.0, 18.0);
    rig.pump();
    // the full title as the menu's first line, then where the session is
    assert!(shown(&rig, "Unassigned - alpha"), "project and machine");
    // the menu's row, not the selected tab's own close button
    let row = common::views::tree_node(&rig, "Close Tab").expect("the menu's Close Tab");
    rig.click(row.x + row.w / 2.0, row.y + row.h / 2.0);
    rig.pump();
    assert!(rig.desk().tabs().is_empty(), "the tab closed");
}

#[test]
fn a_queued_tab_menu_close_keeps_its_resource_after_an_earlier_tab_vanishes() {
    let mut rig = Rig::new_paused(common::calm(), 0);
    rig.ready();
    let keys: Vec<_> = (0..3).map(|at| common::key_of(&rig, at)).collect();
    for key in &keys {
        rig.desk().open_session(key);
    }
    rig.nudge();
    rig.ready();
    let label = {
        let desk = rig.desk();
        desk.tabs()
            .get(desk.tabs().find(&keys[1]).unwrap())
            .unwrap()
            .data
            .label()
            .to_owned()
    };
    let at = rig.center_of(&label).expect("the middle tab");
    right_click(&mut rig, at.x, at.y);
    rig.pump();
    let at = rig.desk().tabs().find(&keys[0]).unwrap();
    rig.desk().close_tab(at);
    rig.nudge();
    rig.pump();
    let close = common::views::tree_node(&rig, "Close Tab").expect("the menu row");
    rig.click(close.x + close.w / 2.0, close.y + close.h / 2.0);
    assert!(rig.desk().tabs().find(&keys[1]).is_none());
    assert!(rig.desk().tabs().find(&keys[2]).is_some());
}

#[cfg(all(target_os = "macos", feature = "native-browser"))]
#[test]
fn browser_opens_beside_its_session_and_closes_with_it() {
    let mut rig = rig();
    rig.click_label("Open view");
    rig.pump();
    rig.click_label("Browser");
    rig.pump();
    let desk = rig.desk();
    let serial = desk.views().shown.expect("Browser is selected");
    assert!(matches!(
        desk.views().get(serial).unwrap().body,
        ev_desk::views::Body::Browser(_)
    ));
    assert_eq!(desk.panes().panes().len(), 2);

    let owner = desk.views().get(serial).unwrap().owner.clone();
    let index = desk.tabs().find(&owner).unwrap();
    desk.close_tab(index);
    assert!(desk.views().get(serial).is_none());
}
