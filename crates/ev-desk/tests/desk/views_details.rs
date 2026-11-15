//! The Details view: a tab of the strip with the session's facts and
//! sections in a centered column, bound to its conversation.

use crate::common;

use common::{Rig, journal_titled};
use ev_desk::views::Body;

fn rig() -> Rig {
    Rig::with_journal(&journal_titled("A named session", &[("hi", "hello")]))
}

fn rect_of(rig: &Rig, label: &str) -> ev_draw::geom::Rect {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label && n.rect().y >= 80.0)
        .map_or_else(|| panic!("no {label:?} below the strip"), |n| n.rect())
}

#[test]
fn the_sections_sit_in_a_column_of_640_points_in_the_middle_of_the_page() {
    let mut rig = rig();
    rig.desk().show_details();
    rig.nudge();
    // the window is 1200 wide with a sidebar of 272: the page is 928
    let header = rect_of(&rig, "Memory");
    assert!((header.w - 640.0).abs() < 1.0, "{header:?}");
    assert!(
        (header.x - (272.0 + (928.0 - 640.0) / 2.0)).abs() < 1.0,
        "{header:?}"
    );
}

#[test]
fn closing_the_conversation_closes_its_details() {
    let mut rig = rig();
    rig.desk().show_details();
    rig.nudge();
    assert_eq!(rig.desk().views().len(), 1);
    rig.desk().close_tab(0);
    rig.pump();
    assert!(
        !rig.desk()
            .views()
            .iter()
            .any(|view| matches!(view.body, Body::Details)),
        "Details goes with the session it shows"
    );
    assert!(rig.desk().views().shown.is_none());
}

#[test]
fn closing_the_shown_view_shows_its_conversation() {
    let mut rig = rig();
    rig.desk().show_details();
    rig.nudge();
    let serial = rig.desk().views().shown.expect("shown");
    rig.desk().close_view(serial);
    rig.pump();
    assert!(rig.desk().conversation_shown());
    assert!(rig.desk().views().is_empty());
}

#[test]
fn a_hidden_details_view_declares_nothing() {
    let mut rig = rig();
    rig.desk().show_details();
    rig.nudge();
    let geometry = |rig: &Rig, label: &str| {
        let geometry = rig.script.handler().geometry();
        (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            .any(|n| n.label() == label)
    };
    assert!(geometry(&rig, "Memory"), "shown: its sections are declared");
    rig.desk().activate_tab(0);
    rig.nudge();
    rig.pump();
    assert!(
        !geometry(&rig, "Memory"),
        "hidden: nothing of it is declared"
    );
    assert!(!rig.desk().views().is_empty(), "the view is still open");
}
