//! A deletion that runs belongs to the window, not to the page: the
//! page may close, and the report still arrives, closes the tabs of the
//! sessions that are gone and says how it went. While it runs, keys do
//! not stop it.

use crate::archive_rig;
use crate::common;

use archive_rig::{World, click_box, closed, rig, session};
use common::{Rig, editor::press};
use ev_host::{Key, Modifiers, code};
use ev_live::SessionStatus;

fn world() -> (Rig, World) {
    rig(vec![
        session("live", "still going", SessionStatus::Idle, 900),
        closed("older", "Fix flaky retries", 100),
        closed("newer", "Write the docs", 500),
    ])
}

/// Checks the first record, asks to delete it and confirms, with the
/// server holding its answer.
fn start_held_deletion(rig: &mut Rig, world: &World) {
    rig.settle("the sidebar", |desk| !desk.sidebar().is_empty());
    let newer = ev_live::SessionKey::new("alpha", "newer");
    rig.desk().open_session(&newer);
    rig.settle("the tab", |desk| !desk.tabs().is_empty());
    rig.desk().open_archives();
    rig.settle("the records", |desk| desk.archive_records() == Some(2));
    rig.pump();
    click_box(rig, 0);
    world.hold_requests(true);
    rig.click_label("Delete");
    rig.settle("the dialog", |desk| desk.archive_dialog() == Some("asking"));
    rig.pump();
    rig.click_label("Delete permanently");
    rig.settle("running", |desk| desk.archive_dialog() == Some("running"));
}

/// Another client can archive a session whose file is being edited here.
#[test]
fn unsaved_edits_that_the_dialog_named_go_with_the_session() {
    let (mut rig, world) = world();
    rig.settle("the sidebar", |desk| !desk.sidebar().is_empty());
    let newer = ev_live::SessionKey::new("alpha", "newer");
    rig.desk().open_session(&newer);
    rig.settle("the tab", |desk| !desk.tabs().is_empty());
    edit(&mut rig, "named.txt");
    start_held_deletion(&mut rig, &world);
    // edited after the dialog: its words did not cover this one
    rig.desk().close_archives();
    edit(&mut rig, "later.txt");
    world.hold_requests(false);
    rig.settle("the report", |desk| {
        desk.notice()
            .is_some_and(|n| n.contains("Deleted 1 session"))
    });
    rig.pump();
    let left: Vec<_> = rig
        .desk()
        .file_tabs()
        .iter()
        .map(|tab| tab.identity.path.clone())
        .collect();
    assert_eq!(left, ["later.txt"]);
}

#[test]
fn edits_to_a_warned_file_survive_the_delete_reply() {
    let (mut rig, world) = world();
    rig.settle("the sidebar", |desk| !desk.sidebar().is_empty());
    rig.desk()
        .open_session(&ev_live::SessionKey::new("alpha", "newer"));
    rig.settle("the tab", |desk| !desk.tabs().is_empty());
    edit(&mut rig, "named.txt");
    start_held_deletion(&mut rig, &world);

    rig.desk().close_archives();
    let serial = rig.desk().file_tabs().iter().next().unwrap().serial;
    rig.pump();
    rig.click_label("named.txt");
    press(&mut rig, 'i');
    rig.type_text("later");
    let text = rig
        .desk()
        .file_tabs()
        .get(serial)
        .unwrap()
        .host
        .editor()
        .text();
    assert!(text.contains("later"));

    world.hold_requests(false);
    rig.settle("the report", |desk| {
        desk.notice()
            .is_some_and(|n| n.contains("Deleted 1 session"))
    });
    rig.pump();
    let tab = rig
        .desk()
        .file_tabs()
        .get(serial)
        .expect("the edited file stays open");
    assert_eq!(tab.host.editor().text(), text);
}

/// Opens `path` of the active session and types in it.
fn edit(rig: &mut Rig, path: &str) {
    let before = rig.desk().documents_consumed();
    rig.desk().open_file(path, 0);
    rig.settle("the file", |desk| desk.documents_consumed() > before);
    rig.pump();
    press(rig, 'i');
    rig.type_text("X");
    let dirty = |tab: &ev_desk::file_tabs::FileTab| tab.dirty();
    assert!(rig.desk().file_tabs().shown_tab().is_some_and(dirty));
}

#[test]
fn leaving_the_page_during_a_deletion_still_reports_it_and_closes_the_tabs() {
    let (mut rig, world) = world();
    start_held_deletion(&mut rig, &world);
    rig.desk().close_archives();
    assert!(!rig.desk().archives_open());
    world.hold_requests(false);
    rig.settle("the report", |desk| {
        desk.notice()
            .is_some_and(|n| n.contains("Deleted 1 session"))
    });
    assert_eq!(world.calls(), ["delete newer"]);
    assert!(
        rig.desk().tabs().is_empty(),
        "the deleted session's tab closed with the page gone"
    );
    assert_eq!(
        rig.desk().tabs().closed().count(),
        0,
        "a deleted session cannot be reopened"
    );
}

#[test]
fn keys_do_not_stop_a_deletion_that_runs_and_a_second_confirm_sends_nothing() {
    let (mut rig, world) = world();
    start_held_deletion(&mut rig, &world);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(rig.desk().archive_dialog(), Some("running"));
    assert!(rig.desk().archives_open());
    rig.click_label("Deleting...");
    world.hold_requests(false);
    rig.settle("the deletion", |desk| desk.archive_records() == Some(1));
    assert_eq!(world.calls(), ["delete newer"], "one deletion, once");
    assert_eq!(
        rig.desk().archive_banner(),
        Some(("Session deletion", "Deleted 1 session"))
    );
}

#[test]
fn a_report_of_an_earlier_deletion_is_not_taken_for_the_next_ones() {
    // the page's tickets restarted at 1 each time it opened: the report
    // of a deletion that outlived its page was taken for the new one's
    let (mut rig, world) = world();
    start_held_deletion(&mut rig, &world);
    rig.desk().close_archives();
    rig.desk().open_archives();
    rig.settle("the records", |desk| desk.archive_records() == Some(2));
    rig.pump();
    // a new page asks for a deletion while the first still runs: the
    // window refuses a second one
    click_box(&mut rig, 0);
    rig.click_label("Delete");
    rig.pump();
    assert_eq!(
        rig.desk().archive_dialog(),
        None,
        "no dialog while a deletion runs"
    );
    world.hold_requests(false);
    rig.settle("the report", |desk| {
        desk.notice()
            .is_some_and(|n| n.contains("Deleted 1 session"))
    });
    assert_eq!(world.calls(), ["delete newer"]);
}

#[test]
fn text_typed_in_a_target_after_confirming_keeps_its_tab_and_is_told() {
    let (mut rig, world) = world();
    rig.settle("the sidebar", |desk| !desk.sidebar().is_empty());
    rig.desk().open_archives();
    rig.settle("the records", |desk| desk.archive_records() == Some(2));
    rig.pump();
    click_box(&mut rig, 0);
    world.hold_requests(true);
    rig.click_label("Delete");
    rig.settle("the dialog", |desk| desk.archive_dialog() == Some("asking"));
    rig.pump();
    rig.click_label("Delete permanently");
    rig.settle("running", |desk| desk.archive_dialog() == Some("running"));
    // the reader leaves the page, opens a target and types
    rig.desk().close_archives();
    let newer = ev_live::SessionKey::new("alpha", "newer");
    rig.desk().open_session(&newer);
    rig.settle("the tab", |desk| !desk.tabs().is_empty());
    rig.desk()
        .feed()
        .expect("a tab")
        .composer
        .field
        .set_text("half a thought");
    world.hold_requests(false);
    rig.settle("the report", |desk| {
        desk.notice()
            .is_some_and(|n| n.contains("Session deletion"))
    });
    assert_eq!(rig.desk().tabs().len(), 1, "the tab stays");
    assert_eq!(
        rig.desk().feed().expect("a tab").composer.field.text(),
        "half a thought"
    );
    let notice = rig.desk().notice().expect("a notice").to_owned();
    assert!(notice.contains("unsent message"), "{notice}");
}

#[test]
fn edits_to_a_warned_draft_survive_the_delete_reply() {
    let (mut rig, world) = world();
    rig.settle("the sidebar", |desk| !desk.sidebar().is_empty());
    rig.desk()
        .open_session(&ev_live::SessionKey::new("alpha", "newer"));
    rig.settle("the tab", |desk| !desk.tabs().is_empty());
    rig.desk().feed().unwrap().composer.field.set_text("first");
    start_held_deletion(&mut rig, &world);

    rig.desk().close_archives();
    rig.desk()
        .feed()
        .unwrap()
        .composer
        .field
        .set_text("first and later");
    world.hold_requests(false);
    rig.settle("the report", |desk| {
        desk.notice()
            .is_some_and(|n| n.contains("Deleted 1 session"))
    });
    assert_eq!(rig.desk().tabs().len(), 1, "the edited draft stays open");
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "first and later"
    );
}

#[test]
fn quitting_during_a_deletion_is_refused_and_says_why() {
    let (mut rig, world) = world();
    start_held_deletion(&mut rig, &world);
    rig.send(ev_host::Event::CloseRequested);
    rig.pump();
    assert!(!rig.script.host().quit_called, "the window stayed");
    assert_eq!(
        rig.desk().notice(),
        Some(ev_desk::archives_words::QUIT_DELETING)
    );
    // once the report is in, the window may end
    world.hold_requests(false);
    rig.settle("the report", |desk| desk.archive_banner().is_some());
    rig.send(ev_host::Event::CloseRequested);
    rig.pump();
    assert!(rig.script.host().quit_called);
}
