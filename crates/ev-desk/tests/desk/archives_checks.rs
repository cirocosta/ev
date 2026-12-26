//! What stays checked on the Archives page while the listing moves
//! under it: only what the reader checked, only while it is listed.

use crate::archive_rig;
use crate::common;

use archive_rig::{World, click_box, click_row, closed, open_page, rig, session, titles};
use common::Rig;
use ev_live::SessionStatus;

fn records(ids: &[(&str, i64)]) -> Vec<ev_live::Summary> {
    let mut all = vec![session("live", "still going", SessionStatus::Idle, 900)];
    all.extend(ids.iter().map(|(id, at)| closed(id, id, *at)));
    all
}

#[test]
fn an_archive_clears_only_its_own_notice_when_titles_repeat() {
    let a = session("a", "Review", SessionStatus::Idle, 300);
    let b = session("b", "Review", SessionStatus::Idle, 200);
    let (key_a, key_b) = (a.key.clone(), b.key.clone());
    let (mut rig, world) = rig(vec![a, b]);
    rig.desk().open_session(&key_a);
    rig.desk().open_session(&key_b);
    rig.settle("both tabs", |desk| desk.tabs().len() == 2);
    let pending = "Archiving \u{201c}Review\u{201d}...";
    // A's request is answered, and its answer waits in the inbox
    rig.desk().archive(&key_a);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !world.calls().iter().any(|c| c.starts_with("archive a ")) {
        assert!(std::time::Instant::now() < deadline, "A was not asked");
        std::thread::yield_now();
    }
    // B, of the same title, starts and is held: its notice shows
    world.hold_requests(true);
    rig.desk().archive(&key_b);
    assert_eq!(rig.desk().notice(), Some(pending));
    // A's answer does not clear B's notice
    rig.settle("A's tab closes", |desk| desk.tabs().len() == 1);
    assert_eq!(rig.desk().notice(), Some(pending), "B is still archiving");
    world.hold_requests(false);
    rig.settle("B's own answer clears it", |desk| {
        desk.tabs().is_empty() && desk.notice().is_none()
    });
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
fn an_uncertain_delete_stops_its_machine_and_what_was_not_sent_is_named_apart() {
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
    world.fail_delete(
        "c",
        DeleteError::Uncertain("reset; may have been deleted".into()),
    );
    rig.click_label("Select all");
    rig.click_label("Delete");
    rig.settle("the dialog", |desk| desk.archive_dialog() == Some("asking"));
    rig.pump();
    rig.click_label("Delete permanently");
    rig.settle("the answer", |desk| desk.archive_banner().is_some());
    let (title, detail) = rig.desk().archive_banner().expect("a banner");
    assert_eq!(title, "Session deletion may be incomplete");
    // whichever went first was doubtful: nothing more is sent to its
    // machine, and the two that were not sent are named apart
    assert!(
        detail.contains("1 session may or may not have been deleted"),
        "{detail}"
    );
    assert!(
        detail.contains("2 sessions not sent, their machine did not answer"),
        "{detail}"
    );
    assert_eq!(world.calls().len(), 1, "one delete went out: {detail}");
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
fn delayed_archive_failure_stays_above_the_invoking_panes_composer() {
    use ev_host::{Key, Modifiers, code};
    use ev_live::{ArchiveError, SessionKey};

    let (mut rig, world) = rig(vec![
        session("left", "Left", SessionStatus::Idle, 900),
        session("right", "Right", SessionStatus::Idle, 800),
    ]);
    rig.settle("the sidebar", |desk| !desk.sidebar().is_empty());
    let left = SessionKey::new("alpha", "left");
    let right = SessionKey::new("alpha", "right");
    rig.resize(1440.0, 800.0);
    rig.desk().open_session(&left);
    rig.nudge();
    rig.desk().open_session(&right);
    rig.nudge();
    rig.key(
        Key::Right,
        Modifiers::META | Modifiers::ALT,
        code::ARROW_RIGHT,
    );
    assert_eq!(rig.desk().panes().panes().len(), 2);

    world.hold_requests(true);
    world.fail_archive(
        "right",
        ArchiveError::Uncertain("upstream timed out".into()),
    );
    rig.desk().archive(&right);
    rig.desk().open_session(&left);
    rig.nudge();
    world.hold_requests(false);
    rig.settle("archive reply", |desk| {
        desk.notice()
            .is_some_and(|n| n.contains("upstream timed out"))
    });
    rig.nudge();
    let desk = rig.desk();
    assert_eq!(desk.tabs().active_tab().unwrap().key, left);
    let field = desk
        .tabs()
        .get(desk.tabs().find(&right).unwrap())
        .unwrap()
        .data
        .composer
        .field_id
        .unwrap();
    let notice = desk.notice().unwrap().to_owned();
    let (x, y, _, h) = rig.rect_of(&notice).expect("archive failure");
    let field = rig
        .script
        .handler()
        .geometry()
        .rect(field)
        .expect("right composer");
    assert!(
        x >= field.x && x < field.x + field.w && y + h <= field.y + 0.01,
        "archive failure at {x},{y} must be above its own field {field:?}"
    );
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
        rig.rect_of(
            "Unsaved changes and unsent messages in these sessions will also be discarded."
        )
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
        rig.rect_of(
            "Unsaved changes and unsent messages in these sessions will also be discarded."
        )
        .is_some()
    );
}

#[test]
fn archiving_closes_the_tab_of_a_session_whose_terminal_was_live() {
    let (mut rig, world) = three();
    world.wire.lock().expect("wire").listing_lags = true;
    rig.settle("the sidebar", |desk| !desk.sidebar().is_empty());
    let live = ev_live::SessionKey::new("alpha", "live");
    rig.desk().open_session(&live);
    rig.settle("the tab", |desk| !desk.tabs().is_empty());
    rig.desk().new_terminal();
    rig.settle("the shell", |desk| {
        let shown = desk.terms().shown_tab();
        shown.is_some_and(|tab| tab.snapshot().status.is_live())
    });
    rig.desk().archive(&live);
    rig.settle("the archive", |_| !world.calls().is_empty());
    rig.settle("the tab went", |desk| desk.tabs().is_empty());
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
    rig.settle("the kept-draft notice", |desk| {
        desk.notice() == Some("Tabs with unsent drafts stay open.")
    });
    assert_eq!(rig.desk().tabs().len(), 1, "the tab stays");
    assert_eq!(
        rig.desk().feed().expect("a tab").composer.field.text(),
        "half a thought"
    );
}

/// Presses and releases at `at`, with `between` run after the press and
/// before the release: the data plane published something in between, so
/// the frame that handles the release takes the new snapshot first.
fn press_at(
    rig: &mut Rig,
    at: (f32, f32),
    modifiers: ev_host::Modifiers,
    between: impl FnOnce(&mut Rig),
) {
    use ev_host::{Button, Event, Pointer, PointerKind};
    let pointer = |kind| {
        Event::Pointer(Pointer {
            kind,
            position: at,
            button: Some(Button::Left),
            clicks: 1,
            modifiers,
            time: ev_host::Time::default(),
        })
    };
    rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, at)));
    rig.pump();
    rig.send(pointer(PointerKind::Down));
    rig.pump();
    between(rig);
    rig.send(pointer(PointerKind::Up));
    rig.pump();
}

fn press_with(rig: &mut Rig, label: &str, between: impl FnOnce(&mut Rig)) {
    let at = rig.center_of(label).expect("a label");
    press_at(rig, (at.x, at.y), ev_host::Modifiers::NONE, between);
}

/// Waits until the data plane published a snapshot the page has not
/// taken, without pumping a frame that would take it.
fn published_unseen(rig: &mut Rig) {
    let started = std::time::Instant::now();
    while !rig.desk().archive_unseen() {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "never published"
        );
        std::thread::yield_now();
    }
}

#[test]
fn select_all_takes_the_records_the_reader_saw_not_those_published_under_the_press() {
    let (mut rig, world) = three();
    open_page(&mut rig, 3);
    press_with(&mut rig, "Select all", |rig| {
        world.list(records(&[("a", 300), ("n", 999), ("b", 200), ("c", 100)]));
        published_unseen(rig);
    });
    assert_eq!(
        rig.desk().archive_records(),
        Some(4),
        "the new record is listed"
    );
    assert_eq!(
        rig.desk().archive_checked(),
        3,
        "but the one the reader never saw is not checked"
    );
}

#[test]
fn a_shift_click_ranges_over_the_records_the_reader_saw() {
    let (mut rig, world) = three();
    open_page(&mut rig, 3);
    click_row(&mut rig, 0);
    let (x, y, w, h) = rig.desk().archive_rect(2).expect("a row in view");
    press_at(
        &mut rig,
        (x + w / 2.0, y + h / 2.0),
        ev_host::Modifiers::SHIFT,
        |rig| {
            // a record sorts in between the anchor and the click
            world.list(records(&[("a", 300), ("n", 250), ("b", 200), ("c", 100)]));
            published_unseen(rig);
        },
    );
    assert_eq!(rig.desk().archive_records(), Some(4));
    assert!(!rig.desk().archive_is_checked("n"), "n was never on screen");
    for id in ["a", "b", "c"] {
        assert!(rig.desk().archive_is_checked(id), "{id}");
    }
}

#[test]
fn a_click_on_a_checkbox_checks_that_record_when_a_newer_one_sorted_in_under_it() {
    let (mut rig, world) = three();
    open_page(&mut rig, 3);
    let (x, y, _, h) = rig.desk().archive_rect(0).expect("a row in view");
    press_at(
        &mut rig,
        (x + 24.0, y + h / 2.0),
        ev_host::Modifiers::NONE,
        |rig| {
            world.list(records(&[("n", 999), ("a", 300), ("b", 200), ("c", 100)]));
            published_unseen(rig);
        },
    );
    assert_eq!(rig.desk().archive_records(), Some(4));
    assert!(rig.desk().archive_is_checked("a"), "the record clicked");
    assert!(
        !rig.desk().archive_is_checked("n"),
        "not what sits at row 0 now"
    );
}

#[test]
fn nothing_can_be_unchecked_under_a_deletion_that_is_planning() {
    let (mut rig, world) = three();
    open_page(&mut rig, 3);
    click_box(&mut rig, 0);
    world.hold_plans(true);
    rig.click_label("Delete");
    rig.settle("planning", |desk| desk.archive_dialog() == Some("planning"));
    rig.pump();
    assert!(
        rig.rect_of("Checking what would be deleted...").is_some(),
        "the dialog is up from the first moment"
    );
    // a click on the list is a click outside the dialog: it cancels, and
    // it unchecks nothing
    click_box(&mut rig, 0);
    assert_eq!(rig.desk().archive_checked(), 1, "the check is still there");
    assert_eq!(rig.desk().archive_dialog(), None);
    world.hold_plans(false);
    // the answer of the plan arrives for a deletion nobody wants now
    rig.settle("the answer", |desk| {
        desk.archive_dialog() != Some("planning")
    });
    rig.pump();
    assert_eq!(
        rig.desk().archive_dialog(),
        None,
        "no dialog from a dropped plan"
    );
    assert_eq!(world.calls(), Vec::<String>::new());
}

#[test]
fn a_press_on_one_record_cannot_release_on_the_next() {
    let (mut rig, world) = three();
    open_page(&mut rig, 3);
    let at = rig.center_of("Full record").expect("the button");
    let selected = |rig: &mut Rig| rig.desk().archive_selected().map(|k| k.id.to_string());
    let first = selected(&mut rig);
    assert_eq!(first.as_deref(), Some("a"));
    press_at(&mut rig, (at.x, at.y), ev_host::Modifiers::NONE, |rig| {
        // the selected record leaves the listing under the held button:
        // the next one is selected and its pane takes the place
        world.list(records(&[("b", 200), ("c", 100)]));
        rig.settle("the listing", |desk| desk.archive_records() == Some(2));
        rig.pump();
    });
    assert_eq!(
        selected(&mut rig).as_deref(),
        Some("b"),
        "the selection moved"
    );
    assert!(
        rig.desk().tabs().is_empty(),
        "the release of a press made on another record opened nothing"
    );
}

#[test]
fn finish_archive_cleanup_is_offered_to_a_closed_session_only() {
    use archive_rig::{cleanup_pending, reviewed};
    let live = cleanup_pending(reviewed(
        session("live-one", "Still going", SessionStatus::Idle, 500),
        "A summary.",
        &[],
        "",
    ));
    let done = cleanup_pending(reviewed(
        closed("done-one", "Finished", 400),
        "A summary.",
        &[],
        "",
    ));
    let (mut rig, world) = rig(vec![
        session("anchor", "Anchor", SessionStatus::Idle, 900),
        live,
        done,
    ]);
    open_page(&mut rig, 2);
    // the live session is the first record
    assert_eq!(titles(&mut rig), ["Still going", "Finished"]);
    assert!(
        rig.rect_of("Finish archive cleanup").is_none(),
        "archiving a live session is not a retry of its cleanup"
    );
    click_row(&mut rig, 1);
    rig.settle("the selection", |desk| {
        desk.archive_selected()
            .is_some_and(|k| &*k.id == "done-one")
    });
    rig.pump();
    assert!(rig.rect_of("Finish archive cleanup").is_some());
    assert!(
        rig.rect_of("Archive cleanup is incomplete. Retry to finish cleanup of this session.")
            .is_some()
    );
    assert!(rig.desk().tabs().is_empty());
    rig.click_label("Finish archive cleanup");
    rig.settle("cleanup completion without a tab", |desk| {
        desk.notice() == Some("Archived \u{201c}Finished\u{201d}")
    });
    assert_eq!(world.calls(), ["archive done-one claim=false owner=true"]);
}

#[test]
fn an_unreviewed_closed_session_can_finish_owned_workspace_cleanup() {
    let (mut rig, world) = rig(vec![
        session("anchor", "Anchor", SessionStatus::Idle, 900),
        archive_rig::cleanup_pending(closed("done-one", "Finished", 400)),
    ]);
    open_page(&mut rig, 1);
    assert!(rig.rect_of("Finish archive cleanup").is_some());
    rig.click_label("Finish archive cleanup");
    rig.settle("cleanup completion without a review", |desk| {
        desk.notice() == Some("Archived \u{201c}Finished\u{201d}")
    });
    assert_eq!(world.calls(), ["archive done-one claim=false owner=true"]);
}

#[test]
fn a_refresh_that_finds_a_new_subagent_sends_no_delete_and_says_so() {
    let (mut rig, world) = three();
    open_page(&mut rig, 3);
    click_box(&mut rig, 0);
    rig.click_label("Delete");
    rig.settle("the dialog", |desk| desk.archive_dialog() == Some("asking"));
    rig.pump();
    // between the confirmation and the deletes a subagent appeared under
    // the record: the machines say so when they are listed again
    let mut child = closed("child", "child", 50);
    child.parent = Some(ev_live::SessionKey::new("alpha", "a"));
    let mut all = records(&[("a", 300), ("b", 200), ("c", 100)]);
    all.push(child);
    *world.fresh.lock().expect("fresh") = Ok(Some(vec![("alpha".into(), all)]));
    rig.click_label("Delete permanently");
    rig.settle("the report", |desk| desk.archive_banner().is_some());
    let (_, detail) = rig.desk().archive_banner().expect("a banner");
    assert!(detail.contains("new subagent"), "{detail}");
    assert_eq!(world.calls(), Vec::<String>::new(), "zero DELETEs went out");
}

#[test]
fn a_drag_between_the_dialog_and_the_dim_keeps_the_dialog() {
    let (mut rig, _world) = three();
    open_page(&mut rig, 3);
    click_box(&mut rig, 0);
    rig.click_label("Delete");
    rig.settle("asking", |desk| desk.archive_dialog() == Some("asking"));
    rig.pump();
    let inside = rig
        .center_of("Delete this archived session?")
        .expect("the title");
    let outside = ev_draw::geom::Point::new(4.0, 4.0);
    rig.drag_text(inside, outside);
    rig.drag_text(outside, inside);
    assert_eq!(rig.desk().archive_dialog(), Some("asking"), "no click");
    rig.click(outside.x, outside.y);
    assert_eq!(
        rig.desk().archive_dialog(),
        None,
        "a click on the dim cancels"
    );
}
