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
