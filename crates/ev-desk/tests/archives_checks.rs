//! What stays checked on the Archives page while the listing moves
//! under it: only what the reader checked, only while it is listed.

mod archive_rig;
mod common;

use archive_rig::{World, click_box, closed, open_page, rig, session};
use common::Rig;
use ev_live::SessionStatus;

fn records(ids: &[(&str, i64)]) -> Vec<ev_live::Summary> {
    let mut all = vec![session("live", "still going", SessionStatus::Idle, 900)];
    all.extend(ids.iter().map(|(id, at)| closed(id, id, *at)));
    all
}

fn three() -> (Rig, World) {
    rig(records(&[("a", 300), ("b", 200), ("c", 100)]))
}

#[test]
fn select_all_checks_the_records_shown_when_it_was_pressed_not_those_that_arrive() {
    let (mut rig, world) = three();
    open_page(&mut rig, 3);
    rig.click_label("Select all");
    assert_eq!(rig.desk().archive_checked(), 3);
    // a peer connects with two more archived sessions
    world.list(records(&[
        ("a", 300),
        ("b", 200),
        ("c", 100),
        ("d", 50),
        ("e", 40),
    ]));
    rig.settle("the new records", |desk| desk.archive_records() == Some(5));
    assert_eq!(
        rig.desk().archive_checked(),
        3,
        "the two that arrived were not checked"
    );
    rig.click_label("Delete");
    rig.settle("the dialog", |desk| desk.archive_dialog() == Some("asking"));
    rig.pump();
    assert!(rig.rect_of("Delete 3 sessions?").is_some());
    rig.click_label("Delete permanently");
    rig.settle("the deletion", |desk| desk.archive_records() == Some(2));
    let mut calls = world.calls();
    calls.sort();
    assert_eq!(calls, ["delete a", "delete b", "delete c"]);
}

#[test]
fn a_record_that_leaves_the_listing_is_not_checked_any_more() {
    let (mut rig, world) = three();
    open_page(&mut rig, 3);
    click_box(&mut rig, 0);
    assert_eq!(rig.desk().archive_checked(), 1);
    world.list(records(&[("b", 200), ("c", 100)]));
    rig.settle("the listing", |desk| desk.archive_records() == Some(2));
    assert_eq!(
        rig.desk().archive_checked(),
        0,
        "no hidden check is left to delete"
    );
}

#[test]
fn the_dialog_of_one_deletion_names_the_session_and_its_machine() {
    let (mut rig, _world) = three();
    open_page(&mut rig, 3);
    click_box(&mut rig, 1);
    rig.click_label("Delete");
    rig.settle("the dialog", |desk| desk.archive_dialog() == Some("asking"));
    rig.pump();
    assert!(rig.rect_of("Delete this archived session?").is_some());
    assert!(
        rig.rect_of("b \u{b7} alpha").is_some(),
        "the reader's last check names what goes"
    );
}
