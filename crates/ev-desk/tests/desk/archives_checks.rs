//! What stays checked on the Archives page while the listing moves
//! under it: only what the reader checked, only while it is listed.

use crate::archive_rig;
use crate::common;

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

#[test]
fn every_failure_is_named_and_an_uncertain_one_is_not_counted_as_kept() {
    use ev_live::DeleteError;
    let (mut rig, world) = three();
    open_page(&mut rig, 3);
    world.fail_delete(
        "a",
        DeleteError::Uncertain("reset; may have been deleted".into()),
    );
    world.fail_delete(
        "b",
        DeleteError::Uncertain("timeout; may have been deleted".into()),
    );
    rig.click_label("Select all");
    rig.click_label("Delete");
    rig.settle("the dialog", |desk| desk.archive_dialog() == Some("asking"));
    rig.pump();
    rig.click_label("Delete permanently");
    rig.settle("the answer", |desk| desk.archive_banner().is_some());
    let (_, detail) = rig.desk().archive_banner().expect("a banner");
    assert!(detail.starts_with("Deleted 1 session"), "{detail}");
    assert!(
        detail.contains("2 sessions may or may not have been deleted"),
        "{detail}"
    );
    assert!(
        detail.contains("alpha / a") && detail.contains("alpha / b"),
        "{detail}"
    );
    assert!(
        !detail.contains("kept"),
        "nothing is known to be kept: {detail}"
    );
}

#[test]
fn an_archive_whose_answer_was_lost_is_not_told_as_failed() {
    let (mut rig, world) = three();
    rig.settle("the sidebar", |desk| !desk.sidebar().is_empty());
    world.fail_archive(
        "live",
        ev_live::ArchiveError::Uncertain("reset; the archive may have completed".into()),
    );
    rig.desk()
        .archive(&ev_live::SessionKey::new("alpha", "live"));
    rig.settle("the answer", |desk| {
        desk.notice().is_some_and(|n| n.contains("may or may not"))
    });
    let notice = rig.desk().notice().expect("a notice").to_owned();
    assert!(!notice.contains("Could not archive"), "{notice}");
    assert!(notice.contains("live"), "{notice}");
}

#[test]
fn a_message_typed_after_the_dialog_opened_is_asked_about_before_the_delete() {
    let (mut rig, world) = three();
    rig.settle("the sidebar", |desk| !desk.sidebar().is_empty());
    let a = ev_live::SessionKey::new("alpha", "a");
    rig.desk().open_session(&a);
    rig.settle("the tab", |desk| !desk.tabs().is_empty());
    rig.desk().open_archives();
    rig.settle("the records", |desk| desk.archive_records() == Some(3));
    rig.pump();
    click_box(&mut rig, 0);
    rig.click_label("Delete");
    rig.settle("the dialog", |desk| desk.archive_dialog() == Some("asking"));
    rig.pump();
    assert!(
        rig.rect_of("Unsaved file drafts in these sessions will also be discarded.")
            .is_none()
    );
    // the reader's draft lands while the dialog is open
    rig.desk()
        .feed()
        .expect("a tab")
        .composer
        .field
        .set_text("half a thought");
    rig.click_label("Delete permanently");
    rig.pump();
    assert_eq!(
        world.calls(),
        Vec::<String>::new(),
        "asked again, not deleted"
    );
    assert_eq!(rig.desk().archive_dialog(), Some("asking"));
    assert!(
        rig.rect_of("Unsaved file drafts in these sessions will also be discarded.")
            .is_some()
    );
}

#[test]
fn archiving_a_session_keeps_the_tab_that_holds_an_unsent_message() {
    let (mut rig, _world) = three();
    rig.settle("the sidebar", |desk| !desk.sidebar().is_empty());
    let live = ev_live::SessionKey::new("alpha", "live");
    rig.desk().open_session(&live);
    rig.settle("the tab", |desk| !desk.tabs().is_empty());
    rig.desk()
        .feed()
        .expect("a tab")
        .composer
        .field
        .set_text("half a thought");
    rig.desk().archive(&live);
    rig.settle("the archive", |desk| {
        desk.notice().is_some_and(|n| n.starts_with("Archived"))
    });
    assert_eq!(rig.desk().tabs().len(), 1, "the tab stays");
    assert_eq!(
        rig.desk().feed().expect("a tab").composer.field.text(),
        "half a thought"
    );
    let notice = rig.desk().notice().expect("a notice").to_owned();
    assert!(notice.contains("unsent message"), "{notice}");
}
