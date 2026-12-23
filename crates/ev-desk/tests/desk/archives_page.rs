//! The Archives page through the window: what it lists and says, the
//! search, selecting and checking records, and the delete dialog with
//! its refusals. The data plane's own rules are in `ev-live`'s
//! `archive_ops` and `archives` tests; these prove the window asks
//! before it deletes and says what the server did.

use crate::archive_rig;
use crate::common;

use archive_rig::{World, child_of, reviewed, rig, session};
use common::Rig;
use ev_host::{Key, Modifiers, code};
use ev_live::{ArchiveError, DeleteError, SessionStatus};

fn closed(id: &str, title: &str, updated: i64) -> ev_live::Summary {
    session(id, title, SessionStatus::Closed, updated)
}

/// The three records of most tests, newest first: `newer`, `kept`,
/// `older`; `live` is not archived and is never listed.
fn world() -> (Rig, World) {
    rig(vec![
        session("live", "still going", SessionStatus::Idle, 900),
        closed("older", "Fix flaky retries", 100),
        closed("newer", "Write the docs", 500),
        reviewed(
            session("kept", "Speed up the build", SessionStatus::Idle, 300),
            "Caching the toolchain halves the build.",
            &["build", "speed"],
            "github.com/acme/atlas",
        ),
    ])
}

fn open_page(rig: &mut Rig, records: usize) {
    rig.settle("the sidebar", |desk| !desk.sidebar().is_empty());
    rig.click_label("More");
    rig.click_label("Archive");
    rig.settle("the page", |desk| desk.archives_open());
    rig.settle("the records", |desk| {
        desk.archive_records() == Some(records)
    });
    rig.pump();
}

fn click_row(rig: &mut Rig, index: usize) {
    let (x, y, w, h) = rig.desk().archive_rect(index).expect("a row in view");
    rig.click(x + w / 2.0, y + h / 2.0);
}

fn click_box(rig: &mut Rig, index: usize) {
    let (x, y, _, h) = rig.desk().archive_rect(index).expect("a row in view");
    rig.click(x + 23.0, y + h / 2.0);
}

fn titles(rig: &mut Rig) -> Vec<String> {
    let n = rig.desk().archive_records().unwrap_or(0);
    (0..n)
        .filter_map(|i| rig.desk().archive_row(i).map(|r| r.0))
        .collect()
}

#[test]
fn the_sidebars_archive_row_opens_the_page_with_archived_sessions_newest_first() {
    let (mut rig, _world) = world();
    open_page(&mut rig, 3);
    assert_eq!(
        titles(&mut rig),
        ["Write the docs", "Speed up the build", "Fix flaky retries"],
        "the session that is not archived is not a record"
    );
    // a row says its state after the date, and names no machine while
    // one machine shows
    let state = |rig: &mut Rig, i| rig.desk().archive_row(i).expect("a row").1;
    assert!(state(&mut rig, 0).ends_with(" \u{b7} Not reviewed"));
    assert!(state(&mut rig, 1).ends_with(" \u{b7} Reviewed"));
    assert!(!state(&mut rig, 1).contains("alpha"));
    assert!(rig.rect_of("Search records").is_some());
    assert!(rig.rect_of("Back to app").is_some());
}

#[test]
fn the_search_keeps_the_records_that_match_every_word() {
    let (mut rig, _world) = world();
    open_page(&mut rig, 3);
    rig.type_text("build speed");
    rig.settle("the search", |desk| desk.archive_records() == Some(1));
    assert_eq!(titles(&mut rig), ["Speed up the build"]);
    // a search that keeps nothing says so
    rig.type_text(" nothing");
    rig.settle("no match", |desk| desk.archive_records() == Some(0));
    rig.pump();
    assert!(rig.rect_of("No matching sessions").is_some());
}

#[test]
fn selecting_a_record_shows_its_summary_and_the_actions_its_state_allows() {
    let (mut rig, _world) = world();
    open_page(&mut rig, 3);
    // the first record is selected: not reviewed
    assert!(rig.rect_of("No summary yet").is_some());
    assert!(rig.rect_of("Review this archive").is_some());
    assert!(rig.rect_of("Start from context").is_none());
    click_row(&mut rig, 1);
    rig.settle("the selection", |desk| {
        desk.archive_selected().is_some_and(|k| &*k.id == "kept")
    });
    rig.pump();
    assert!(rig.rect_of("Approved summary").is_some());
    assert!(rig.rect_of("Start from context").is_some());
    assert!(rig.rect_of("Review this archive").is_none());
    assert!(rig.rect_of("Full record").is_some());
    assert!(rig.rect_of("Execution timeline").is_some());
    assert!(
        rig.rect_of("Caching the toolchain halves the build.")
            .is_some()
    );
    // the details are folded until asked for
    assert!(rig.rect_of("github.com/acme/atlas").is_none());
    rig.click_label("Record details");
    rig.pump();
    assert!(rig.rect_of("github.com/acme/atlas").is_some());
}

#[test]
fn start_from_context_opens_home_with_a_block_that_cites_the_summary() {
    let (mut rig, _world) = world();
    rig.desk().open_home();
    rig.nudge();
    rig.type_text("then cut the tests");
    open_page(&mut rig, 3);
    click_row(&mut rig, 1);
    rig.settle("the selection", |desk| {
        desk.archive_selected().is_some_and(|k| &*k.id == "kept")
    });
    rig.pump();
    rig.click_label("Start from context");
    rig.settle("home", |desk| desk.start_page() == Some("home"));
    assert!(!rig.desk().archives_open(), "the page is put away");
    let text = rig.desk().start_message().expect("Home's box").to_owned();
    assert!(text.starts_with("Continue from this archived session as reference material"));
    assert!(text.contains("Source: ev session kept on alpha"));
    assert!(text.contains("Labels: build, speed"));
    assert!(text.contains("Caching the toolchain halves the build."));
    // the draft that was on Home answers the block's last line
    assert!(text.ends_with("What I want to do next:\nthen cut the tests"));
}

#[test]
fn the_execution_timeline_opens_beside_the_session() {
    let (mut rig, _world) = world();
    open_page(&mut rig, 3);
    rig.click_label("Execution timeline");
    rig.settle("the tab", |desk| !desk.tabs().is_empty());
    let key = rig.desk().active_key().cloned().expect("a tab");
    assert_eq!(&*key.id, "newer");
    let timeline = rig.desk().views().find_timeline(&key);
    assert!(timeline.is_some());
    assert_eq!(rig.desk().views().shown, timeline);
}

#[test]
fn the_full_record_opens_the_session_in_a_tab() {
    let (mut rig, _world) = world();
    open_page(&mut rig, 3);
    rig.click_label("Full record");
    rig.settle("the tab", |desk| !desk.tabs().is_empty());
    let key = rig.desk().feed().map(|f| f.key().clone()).expect("a tab");
    assert_eq!(&*key.id, "newer");
    assert!(!rig.desk().archives_open());
}

#[test]
fn deleting_asks_first_and_only_a_confirmation_deletes() {
    let (mut rig, world) = world();
    open_page(&mut rig, 3);
    click_box(&mut rig, 0);
    assert_eq!(rig.desk().archive_checked(), 1);
    rig.click_label("Delete");
    rig.settle("the dialog", |desk| desk.archive_dialog() == Some("asking"));
    rig.pump();
    assert!(rig.rect_of("Delete this archived session?").is_some());
    assert!(
        rig.rect_of(
            "Its history and attachments are removed for good. Workspace files are not removed."
        )
        .is_some()
    );
    assert_eq!(
        world.calls(),
        Vec::<String>::new(),
        "nothing before the click"
    );
    // Cancel leaves everything as it was
    rig.click_label("Cancel");
    assert_eq!(rig.desk().archive_dialog(), None);
    assert_eq!(rig.desk().archive_records(), Some(3));
    assert_eq!(world.calls(), Vec::<String>::new());
    // Esc leaves it too
    rig.click_label("Delete");
    rig.settle("the dialog again", |desk| {
        desk.archive_dialog() == Some("asking")
    });
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(rig.desk().archive_dialog(), None);
    assert_eq!(world.calls(), Vec::<String>::new());
    // confirmed
    rig.click_label("Delete");
    rig.settle("the dialog a third time", |desk| {
        desk.archive_dialog() == Some("asking")
    });
    rig.pump();
    rig.click_label("Delete permanently");
    // the report arrives by its own path: settle on what it sets
    rig.settle("the report", |desk| desk.archive_banner().is_some());
    // the listing without the record comes by its own path
    rig.settle("the listing", |desk| desk.archive_records() == Some(2));
    assert_eq!(world.calls(), ["delete newer"]);
    rig.pump();
    assert_eq!(
        rig.desk().archive_banner(),
        Some(("Session deletion", "Deleted 1 session"))
    );
    assert_eq!(rig.desk().archive_checked(), 0);
}

#[test]
fn select_all_checks_every_shown_record_and_the_dialog_counts_them() {
    let (mut rig, world) = world();
    open_page(&mut rig, 3);
    rig.click_label("Select all");
    assert_eq!(rig.desk().archive_checked(), 3);
    // unchecking one leaves the others checked
    click_box(&mut rig, 1);
    assert_eq!(rig.desk().archive_checked(), 2);
    rig.click_label("Delete");
    rig.settle("the dialog", |desk| desk.archive_dialog() == Some("asking"));
    rig.pump();
    assert!(rig.rect_of("Delete 2 sessions?").is_some());
    assert_eq!(world.calls(), Vec::<String>::new());
    rig.click_label("Delete permanently");
    rig.settle("the report", |desk| desk.archive_banner().is_some());
    rig.settle("the listing", |desk| desk.archive_records() == Some(1));
    let mut calls = world.calls();
    calls.sort();
    assert_eq!(
        calls,
        ["delete newer", "delete older"],
        "the unchecked one stays"
    );
}

#[test]
fn a_subagent_of_a_session_that_is_not_archived_is_refused_with_the_old_words() {
    let (mut rig, world) = rig(vec![
        session("owner", "Owner", SessionStatus::Idle, 900),
        child_of(closed("sub", "A subagent", 500), "owner"),
        closed("solo", "Alone", 100),
    ]);
    open_page(&mut rig, 2);
    // the subagent is the first record
    assert_eq!(titles(&mut rig), ["A subagent", "Alone"]);
    click_box(&mut rig, 0);
    rig.click_label("Delete");
    rig.settle("the answer", |desk| desk.archive_banner().is_some());
    rig.pump();
    let (title, detail) = rig.desk().archive_banner().expect("a banner");
    assert_eq!(title, "Could not delete sessions");
    assert_eq!(
        detail,
        "A subagent: Archive the parent session before deleting its subagent"
    );
    assert_eq!(rig.desk().archive_dialog(), None, "no dialog for nothing");
    assert_eq!(world.calls(), Vec::<String>::new());
}

#[test]
fn a_lost_answer_is_told_as_uncertain_and_the_record_stays() {
    let (mut rig, world) = world();
    open_page(&mut rig, 3);
    world.fail_delete(
        "newer",
        DeleteError::Uncertain("connection reset; the session may have been deleted".into()),
    );
    click_box(&mut rig, 0);
    rig.click_label("Delete");
    rig.settle("the dialog", |desk| desk.archive_dialog() == Some("asking"));
    rig.pump();
    rig.click_label("Delete permanently");
    rig.settle("the answer", |desk| desk.archive_banner().is_some());
    let (title, detail) = rig.desk().archive_banner().expect("a banner");
    assert_eq!(title, "Session deletion may be incomplete");
    // an uncertain delete is neither kept nor deleted: it is named apart
    assert!(!detail.contains("kept"), "{detail}");
    assert!(
        detail.contains("1 session may or may not have been deleted"),
        "{detail}"
    );
    assert!(detail.contains("alpha / newer"), "{detail}");
    assert!(
        detail.contains("the session may have been deleted"),
        "{detail}"
    );
    assert_eq!(rig.desk().archive_records(), Some(3), "it is still listed");
}

#[test]
fn escape_clears_the_checks_before_it_leaves_the_page() {
    let (mut rig, _world) = world();
    open_page(&mut rig, 3);
    click_box(&mut rig, 0);
    assert_eq!(rig.desk().archive_checked(), 1);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(rig.desk().archive_checked(), 0);
    assert!(rig.desk().archives_open());
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(!rig.desk().archives_open());
}

#[test]
fn archiving_starts_at_once_and_another_clients_control_arms_the_next_click() {
    let (mut rig, world) = rig(vec![session("owner", "Owner", SessionStatus::Idle, 900)]);
    rig.settle("the sidebar", |desk| !desk.sidebar().is_empty());
    world.fail_archive("owner", ArchiveError::NotController);
    let key = ev_live::SessionKey::new("alpha", "owner");
    rig.desk().archive(&key);
    rig.settle("the refusal", |desk| {
        desk.notice() == Some(ev_desk::archives_words::CONTROL)
    });
    assert_eq!(
        world.calls(),
        ["archive owner claim=false force=false owner=true"]
    );
    // the second click takes control and archives, with no dialog between
    rig.desk().open_session(&key);
    rig.settle("the tab", |desk| !desk.tabs().is_empty());
    rig.desk().archive(&key);
    rig.settle("the archive", |desk| desk.tabs().is_empty());
    assert_ne!(rig.desk().notice(), Some("Archived owner"));
    assert_eq!(
        world.calls()[1],
        "archive owner claim=true force=false owner=true"
    );
    assert_eq!(rig.desk().archive_dialog(), None);
}

#[test]
fn a_workspace_that_could_not_be_removed_is_told_and_the_library_opens() {
    let (mut rig, world) = rig(vec![session("owner", "Owner", SessionStatus::Idle, 900)]);
    rig.settle("the sidebar", |desk| !desk.sidebar().is_empty());
    world.fail_archive("owner", ArchiveError::WorkspaceDirty("dirty".into()));
    rig.desk()
        .archive(&ev_live::SessionKey::new("alpha", "owner"));
    rig.settle("the page", |desk| desk.archives_open());
    assert_eq!(
        rig.desk().notice(),
        Some("Workspace kept: uncommitted files or unpushed commits prevent cleanup.")
    );
}

#[test]
fn back_to_app_puts_the_page_away() {
    let (mut rig, _world) = world();
    open_page(&mut rig, 3);
    rig.click_label("Back to app");
    assert!(!rig.desk().archives_open());
    assert_eq!(rig.desk().archive_records(), None);
}

#[test]
fn up_and_down_browse_from_the_search_and_enter_opens_the_full_record() {
    let (mut rig, _world) = world();
    open_page(&mut rig, 3);
    let selected = |rig: &mut Rig| rig.desk().archive_selected().map(|k| k.id.to_string());
    assert_eq!(selected(&mut rig).as_deref(), Some("newer"));
    rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    assert_eq!(selected(&mut rig).as_deref(), Some("kept"));
    rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    assert_eq!(
        selected(&mut rig).as_deref(),
        Some("older"),
        "the end stays"
    );
    rig.key(Key::Up, Modifiers::NONE, code::ARROW_UP);
    assert_eq!(selected(&mut rig).as_deref(), Some("kept"));
    rig.enter(false);
    rig.settle("the tab", |desk| !desk.tabs().is_empty());
    let key = rig.desk().feed().map(|f| f.key().clone()).expect("a tab");
    assert_eq!(&*key.id, "kept");
}

#[test]
fn command_a_on_the_list_checks_every_shown_record() {
    let (mut rig, _world) = world();
    open_page(&mut rig, 3);
    // a click on a row gives the list the keyboard
    click_row(&mut rig, 1);
    rig.cmd('a', code::A);
    assert_eq!(rig.desk().archive_checked(), 3);
}

#[test]
fn the_dialog_warns_when_a_session_to_delete_has_an_unsent_message() {
    let (mut rig, world) = world();
    rig.settle("the sidebar", |desk| !desk.sidebar().is_empty());
    let newer = ev_live::SessionKey::new("alpha", "newer");
    rig.desk().open_session(&newer);
    rig.settle("the tab", |desk| !desk.tabs().is_empty());
    rig.desk()
        .feed()
        .expect("a tab")
        .composer
        .field
        .set_text("half a thought");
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
        .is_some()
    );
    rig.click_label("Delete permanently");
    rig.settle("the report", |desk| desk.archive_banner().is_some());
    assert_eq!(world.calls(), ["delete newer"]);
    assert!(
        rig.desk().tabs().is_empty(),
        "the deleted session's tab closed"
    );
}

#[test]
fn narrow_archives_give_the_list_a_readable_finite_viewport() {
    let (mut rig, _world) = world();
    open_page(&mut rig, 3);
    rig.desk().set_sidebar_open(false);
    rig.resize(400.0, 900.0);
    let row = rig.desk().archive_rect(0).expect("a visible list row");
    assert!(
        row.2 >= 320.0,
        "list must use the narrow reading column: {row:?}"
    );
    assert!(
        row.1 >= 36.0 && row.1 + row.3 <= 900.0,
        "visible row: {row:?}"
    );
    assert!(
        rig.rect_of("Full record").is_none(),
        "list and preview must not compete for narrow width"
    );
    let (x, y, w, h) = rig.rect_of("Search records").unwrap();
    assert!(x >= 0.0 && x + w <= 400.0 && y + h < 900.0);
}

#[test]
fn narrow_archives_retain_filter_checks_and_record_folds_through_navigation() {
    let (mut rig, _world) = world();
    open_page(&mut rig, 3);
    rig.desk().set_sidebar_open(false);
    rig.resize(400.0, 900.0);
    rig.click_label("Search records");
    rig.type_text("the");
    rig.settle("filtered records", |desk| desk.archive_records() == Some(2));
    rig.pump();
    click_box(&mut rig, 0);
    assert_eq!(rig.desk().archive_checked(), 1);
    assert!(
        rig.rect_of("Search records").is_some(),
        "checkbox stays in list"
    );
    rig.click_label("Delete");
    rig.settle("delete dialog", |desk| {
        desk.archive_dialog() == Some("asking")
    });
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(rig.desk().archive_dialog(), None);
    assert_eq!(
        rig.desk().archive_checked(),
        1,
        "dialog dismisses before checks"
    );
    click_row(&mut rig, 1);
    assert!(rig.rect_of("Search records").is_none());
    assert!(rig.rect_of("Approved summary").is_some());
    rig.click_label("Record details");
    assert!(rig.rect_of("github.com/acme/atlas").is_some());
    rig.resize(1400.0, 900.0);
    assert!(rig.rect_of("Search records").is_some());
    assert!(rig.rect_of("github.com/acme/atlas").is_some());
    rig.resize(400.0, 900.0);
    assert!(
        rig.rect_of("Search records").is_none(),
        "preview survives resize"
    );
    rig.click_label("Back to records");
    rig.click_label("Search records");
    rig.cmd('a', code::A);
    rig.cmd('c', code::C);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("the"));
    assert_eq!(rig.desk().archive_checked(), 1);
    assert_eq!(&*rig.desk().archive_selected().unwrap().id, "kept");
    click_row(&mut rig, 1);
    assert!(
        rig.rect_of("github.com/acme/atlas").is_some(),
        "fold retained"
    );
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(rig.desk().archive_checked(), 0);
    assert!(
        rig.rect_of("Search records").is_none(),
        "checks clear before preview"
    );
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.rect_of("Search records").is_some());
    assert!(rig.desk().archives_open());
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(!rig.desk().archives_open());
}

#[test]
fn narrow_keyboard_reaches_the_preview_and_full_record() {
    let (mut rig, _world) = world();
    open_page(&mut rig, 3);
    rig.desk().set_sidebar_open(false);
    rig.resize(400.0, 900.0);
    // the search's keyboard focus survives moving the list from its wide
    // side column to the narrow viewport.
    rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    assert_eq!(&*rig.desk().archive_selected().unwrap().id, "kept");
    // from the search, Tab passes Select all and the list before Preview record.
    for _ in 0..3 {
        rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    }
    rig.enter(false);
    assert!(
        rig.rect_of("Approved summary").is_some(),
        "keyboard preview"
    );
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.rect_of("Search records").is_some());
    rig.enter(false);
    assert!(!rig.desk().archives_open(), "Enter opens the full record");
    assert_eq!(&*rig.desk().active_key().unwrap().id, "kept");
    rig.desk().open_archives();
    rig.nudge();
    rig.settle("records again", |desk| desk.archive_records() == Some(3));
    rig.pump();
    click_row(&mut rig, 1);
    assert!(rig.rect_of("Back to records").is_some());
    rig.resize(1400.0, 900.0);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(
        !rig.desk().archives_open(),
        "a retained preview flag must not intercept wide Escape"
    );
}

#[test]
fn narrow_list_shows_the_deletion_report_after_its_last_record_goes() {
    let (mut rig, world) = rig(vec![
        session("live", "still going", SessionStatus::Idle, 900),
        closed("last", "Last archived record", 100),
    ]);
    open_page(&mut rig, 1);
    rig.resize(640.0, 420.0);
    click_box(&mut rig, 0);
    rig.click_label("Delete");
    rig.settle("delete dialog", |desk| {
        desk.archive_dialog() == Some("asking")
    });
    rig.click_label("Delete permanently");
    rig.settle("deletion report and empty list", |desk| {
        desk.archive_banner().is_some() && desk.archive_records() == Some(0)
    });
    assert_eq!(world.calls(), ["delete last"]);
    let report = rig.rect_of("Deleted 1 session").expect("visible report");
    assert!(report.1 + report.3 < 420.0);
    assert!(rig.rect_of("No archived sessions yet").is_some());
    rig.click_label("Dismiss");
    assert!(rig.rect_of("Deleted 1 session").is_none());
    assert!(rig.rect_of("No archived sessions yet").is_some());
}

#[test]
fn narrow_list_owns_a_finite_viewport_and_reaches_its_last_row() {
    use ev_host::{Event, Scroll, ScrollUnit};

    let records = std::iter::once(session("live", "still going", SessionStatus::Idle, 900))
        .chain((0..60).map(|n| closed(&format!("r{n}"), &format!("Archived record {n}"), n)))
        .collect();
    let (mut rig, _world) = rig(records);
    open_page(&mut rig, 60);
    // the visible sidebar leaves only the narrow main column at 640.
    rig.resize(640.0, 900.0);
    let sidebar = rig.desk().sidebar_width();
    let first = rig.desk().archive_rect(0).unwrap();
    assert!(
        first.0 >= sidebar && first.0 + first.2 <= 640.0 && first.2 > 200.0,
        "{first:?}"
    );
    rig.settle("list viewport prepared", ev_desk::app::Desk::archive_ready);
    rig.send(Event::Scroll(
        Scroll::new((0.0, -10000.0), ScrollUnit::Pixels)
            .with_position((first.0 + first.2 / 2.0, first.1 + first.3 / 2.0)),
    ));
    rig.settle("last row prepared", |desk| {
        desk.archive_rect(59)
            .is_some_and(|(_, y, _, h)| y >= first.1 && y + h <= 900.0)
    });
    let last = rig.desk().archive_rect(59).unwrap();
    assert!(last.1 > first.1, "list fills a finite viewport: {last:?}");
    let hint = rig
        .rect_of(if cfg!(target_os = "macos") {
            "↑ / ↓ to browse · ↩ to open"
        } else {
            "Up / Down to browse · Enter to open"
        })
        .expect("list navigation hint");
    assert!(last.1 + last.3 <= hint.1, "the list stops above its hint");
    let selected = rig.desk().archive_selected().cloned();
    // a row under the list's head is clipped out of the pointer's hit area.
    rig.click(first.0 + first.2 * 0.8, first.1 - 4.0);
    assert_eq!(rig.desk().archive_selected(), selected.as_ref());
    assert!(rig.rect_of("Back to records").is_none());
    click_row(&mut rig, 59);
    assert_eq!(&*rig.desk().archive_selected().unwrap().id, "r0");
    assert!(rig.rect_of("Back to records").is_some());
}
