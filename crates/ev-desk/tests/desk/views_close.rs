//! Cmd-W closes what is on screen: with a view shown, that view, and the
//! conversation under it stays open and comes back (#views). Each kind is
//! pinned, because closing the wrong thing loses the reader's place.

use crate::common;

use common::{Rig, calm};
use ev_desk::views::Body;
use ev_host::code;

/// Conversations, the first one opened shown last.
fn two() -> Rig {
    let mut rig = Rig::new(calm(), 2);
    rig.ready();
    let (a, b) = (
        rig.desk().sidebar().key_at(0).expect("a"),
        rig.desk().sidebar().key_at(1).expect("b"),
    );
    rig.desk().open_session(&b);
    rig.ready();
    rig.desk().open_session(&a);
    rig.ready();
    rig
}

fn check(rig: &mut Rig, owner: &ev_live::SessionKey, what: &str) {
    let before = rig.desk().tabs().len();
    rig.cmd('w', code::W);
    rig.pump();
    assert_eq!(
        rig.desk().tabs().len(),
        before,
        "{what}: no conversation closed"
    );
    assert_eq!(
        rig.desk().active_key(),
        Some(owner),
        "{what}: its owner shows"
    );
    assert!(rig.desk().conversation_shown(), "{what}: the conversation");
    assert!(rig.desk().views().is_empty(), "{what}: the view is closed");
}

#[test]
fn cmd_w_closes_the_files_view_and_shows_its_owner() {
    let mut rig = two();
    let owner = rig.desk().active_key().cloned().expect("a");
    rig.desk().open_files_view();
    rig.nudge();
    assert!(!rig.desk().conversation_shown());
    check(&mut rig, &owner, "Files");
}

#[test]
fn cmd_w_closes_the_details_view_and_shows_its_owner() {
    let mut rig = two();
    let owner = rig.desk().active_key().cloned().expect("a");
    rig.desk().open_details_view();
    rig.nudge();
    check(&mut rig, &owner, "Details");
}

#[test]
fn cmd_w_closes_the_transcript_and_shows_its_owner() {
    let mut rig = two();
    let owner = rig.desk().active_key().cloned().expect("a");
    rig.desk().open_transcript(&owner, None);
    rig.nudge();
    assert!(
        rig.desk()
            .views()
            .shown
            .and_then(|s| rig.desk().views().get(s))
            .is_some_and(|v| matches!(v.body, Body::Transcript(_)))
    );
    check(&mut rig, &owner, "Transcript");
}

#[test]
fn cmd_w_closes_a_shown_file_and_shows_its_owner() {
    let mut rig = two();
    let owner = rig.desk().active_key().cloned().expect("a");
    rig.desk().open_file("notes.txt", 0);
    rig.nudge();
    assert!(!rig.desk().conversation_shown());
    check(&mut rig, &owner, "a file");
}

#[test]
fn the_close_button_of_the_shown_files_tab_closes_it_and_shows_its_owner() {
    let mut rig = two();
    let owner = rig.desk().active_key().cloned().expect("a");
    rig.desk().open_files_view();
    rig.nudge();
    rig.pump();
    let before = rig.desk().tabs().len();
    let close = rig
        .script
        .handler()
        .geometry()
        .iter()
        .filter(|node| node.label() == "Close Tab")
        .map(|node| node.rect())
        .max_by(|a, b| a.x.total_cmp(&b.x))
        .expect("the right pane's close button");
    rig.click(close.x + close.w / 2.0, close.y + close.h / 2.0);
    rig.pump();
    assert_eq!(rig.desk().tabs().len(), before);
    assert_eq!(rig.desk().active_key(), Some(&owner));
    assert!(rig.desk().conversation_shown());
    assert!(rig.desk().views().is_empty());
}
