//! The notification inbox: the bell's count, the panel behind it, and
//! the requests it sends. The servers raise the notifications and keep
//! the read state, so the window changes only when a server's stream
//! says so; a test that asserts something did not change waits first on
//! `inbox_answers`, which proves the answer was consumed.

use crate::common;
use crate::inbox_rig;

use chrono::{Local, TimeZone};
use ev_live::RequestError;
use inbox_rig::{note, rig};

/// Local noon of a fixed day, in milliseconds: far from midnight in any
/// zone, so "today" and "earlier" do not depend on when the test runs.
fn noon() -> i64 {
    Local
        .with_ymd_and_hms(2026, 10, 24, 12, 0, 0)
        .earliest()
        .expect("noon")
        .timestamp_millis()
}

fn at(offset_minutes: i64) -> String {
    let when = noon() + offset_minutes * 60_000;
    chrono::DateTime::from_timestamp_millis(when)
        .expect("a time")
        .to_rfc3339()
}

fn unread(id: &str, level: &str) -> ev_live::Notification {
    note(id, &format!("title {id}"), level, &at(-5), false)
}

/// Pumps until the bell shows `text` (and nothing else of the counts).
fn wait_badge(rig: &mut common::Rig, text: &str) {
    rig.settle(&format!("badge {text}"), |desk| {
        ev_desk::inbox::badge(desk.inbox_unread()) == text
    });
    rig.pump();
    assert!(
        text.is_empty() || rig.rect_of(text).is_some(),
        "the bell draws {text:?}"
    );
}

fn open_panel(rig: &mut common::Rig) {
    rig.click_label("Notification center");
    rig.settle("the panel", |desk| desk.inbox_open());
    rig.pump();
}

#[test]
fn the_count_reads_nine_and_caps_at_nine_plus() {
    // the old bell shows the count up to 9 and `9+` past it
    let nine: Vec<_> = (0..9)
        .map(|n| unread(&format!("n{n}"), "important"))
        .collect();
    let (mut rig, server) = rig(noon(), nine);
    wait_badge(&mut rig, "9");
    server.upsert(unread("tenth", "important"));
    wait_badge(&mut rig, "9+");
}

#[test]
fn a_quiet_notification_does_not_count() {
    let (mut rig, server) = rig(noon(), vec![unread("q", "quiet")]);
    server.upsert(unread("a", "important"));
    // the loud one is the second event of the stream: once it counts,
    // the quiet one before it was consumed and did not
    wait_badge(&mut rig, "1");
    assert_eq!(rig.desk().inbox_unread(), 1);
}

#[test]
fn an_empty_inbox_reads_all_caught_up() {
    let (mut rig, _server) = rig(noon(), Vec::new());
    open_panel(&mut rig);
    assert!(rig.rect_of("All caught up").is_some());
    assert!(rig.rect_of("Mark all read").is_none());
}

#[test]
fn the_panel_groups_entries_under_today_and_earlier() {
    let old = note("old", "an older one", "normal", &at(-3 * 24 * 60), false);
    let (mut rig, _server) = rig(noon(), vec![unread("a", "important"), old]);
    wait_badge(&mut rig, "2");
    open_panel(&mut rig);
    let (today, earlier) = (rig.rect_of("Today"), rig.rect_of("Earlier"));
    let (first, second) = (rig.rect_of("title a"), rig.rect_of("an older one"));
    assert!(today.is_some() && earlier.is_some() && first.is_some() && second.is_some());
    let y = |r: Option<(f32, f32, f32, f32)>| r.expect("drawn").1;
    assert!(y(today) < y(first) && y(first) < y(earlier) && y(earlier) < y(second));
}

/// Waits until the window consumed `n` answers.
fn answered(rig: &mut common::Rig, n: u64) {
    rig.settle("the server's answer", |desk| desk.inbox_answers() >= n);
}

#[test]
fn opening_an_entry_opens_its_session_and_marks_it_read_on_the_wire() {
    let (mut rig, server) = rig(noon(), vec![unread("a", "important")]);
    wait_badge(&mut rig, "1");
    open_panel(&mut rig);
    rig.click_label("title a");
    answered(&mut rig, 1);
    assert_eq!(server.reads(), [("alpha".to_owned(), vec!["a".to_owned()])]);
    let key = rig.desk().feed().map(|f| f.key().clone()).expect("a tab");
    assert_eq!((&*key.machine, &*key.id), ("alpha", "fixture"));
    // the server has not said it is read: the count has not moved
    assert_eq!(rig.desk().inbox_unread(), 1);
    server.upsert(note("a", "title a", "important", &at(-5), true));
    wait_badge(&mut rig, "");
}

#[test]
fn a_new_notification_keeps_the_keyboard_on_the_same_card() {
    use ev_host::{Key, Modifiers, code};

    let (mut rig, server) = rig(noon(), vec![unread("a", "important")]);
    wait_badge(&mut rig, "1");
    open_panel(&mut rig);
    let focused_on_a = |rig: &common::Rig| {
        let driver = rig.script.handler();
        driver
            .geometry()
            .iter()
            .any(|node| Some(node.id()) == driver.focused_node_id() && node.label() == "title a")
    };
    for _ in 0..16 {
        if focused_on_a(&rig) {
            break;
        }
        rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    }
    assert!(focused_on_a(&rig), "the original card has the keyboard");

    server.upsert(note("b", "title b", "important", &at(-1), false));
    wait_badge(&mut rig, "2");
    assert!(rig.rect_of("title b").unwrap().1 < rig.rect_of("title a").unwrap().1);
    assert!(focused_on_a(&rig), "the original card keeps the keyboard");
}

#[test]
fn mark_all_read_sends_the_ids_and_the_count_falls_when_the_server_says() {
    let (mut rig, server) = rig(
        noon(),
        vec![unread("a", "important"), unread("b", "normal")],
    );
    wait_badge(&mut rig, "2");
    open_panel(&mut rig);
    rig.click_label("Mark all read");
    answered(&mut rig, 1);
    let reads = server.reads();
    assert_eq!(reads.len(), 1);
    let mut ids = reads[0].1.clone();
    ids.sort();
    assert_eq!(ids, ["a", "b"]);
    assert_eq!(rig.desk().inbox_unread(), 2, "not before the server says");
    server.upsert(note("a", "title a", "important", &at(-5), true));
    server.upsert(note("b", "title b", "normal", &at(-5), true));
    wait_badge(&mut rig, "");
    rig.pump();
    assert!(rig.rect_of("All caught up").is_some());
}

#[test]
fn a_failed_mark_read_leaves_the_entry_unread_and_says_why() {
    let (mut rig, server) = rig(noon(), vec![unread("a", "important")]);
    wait_badge(&mut rig, "1");
    open_panel(&mut rig);
    server.fail_next(RequestError::new("the store is read-only"));
    rig.click_label("title a");
    answered(&mut rig, 1);
    // opening the session put the panel away: look at it again
    open_panel(&mut rig);
    assert_eq!(rig.desk().inbox_unread(), 1);
    assert!(
        rig.rect_of("Could not mark read: the store is read-only")
            .is_some(),
        "the card says why"
    );
    server.upsert(note("a", "updated a", "important", &at(-1), false));
    rig.until_shown("updated a");
    assert!(
        rig.rect_of("Could not mark read: the store is read-only")
            .is_none()
    );
}

#[test]
fn an_action_runs_on_the_server_and_a_refusal_for_control_arms_it() {
    let (mut rig, server) = rig(noon(), vec![unread("a", "important")]);
    wait_badge(&mut rig, "1");
    open_panel(&mut rig);
    server.fail_next(RequestError::NotController {
        controller: "".into(),
    });
    rig.click_label("Approve");
    answered(&mut rig, 1);
    rig.pump();
    let first = server.acts();
    assert_eq!(
        (
            first[0].id.as_str(),
            first[0].action.as_str(),
            first[0].claim
        ),
        ("a", "approve", false)
    );
    assert_eq!(first[0].state, "s1");
    assert!(
        rig.rect_of("Click again").is_some(),
        "the first click armed it"
    );
    // the second click takes control: the same action, claiming
    rig.click_label("Click again");
    answered(&mut rig, 2);
    let acts = server.acts();
    assert_eq!(acts.len(), 2);
    assert!(acts[1].claim && acts[1].action == "approve");
}

#[test]
fn an_updated_notification_requires_its_own_confirmation() {
    let (mut rig, server) = rig(noon(), vec![unread("a", "important")]);
    wait_badge(&mut rig, "1");
    open_panel(&mut rig);
    server.fail_next(RequestError::NotController {
        controller: "".into(),
    });
    rig.click_label("Approve");
    answered(&mut rig, 1);
    assert!(rig.rect_of("Click again").is_some());
    server.upsert(note("b", "an unrelated card", "important", &at(-2), false));
    rig.until_shown("an unrelated card");
    assert!(rig.rect_of("Click again").is_some());

    let mut changed = note("a", "updated a", "important", &at(-1), false);
    changed.state = "s2".into();
    server.upsert(changed);
    rig.until_shown("updated a");
    assert!(rig.rect_of("Click again").is_none());
    rig.click_label("Approve");
    answered(&mut rig, 2);
    let acts = server.acts();
    assert_eq!(acts[1].state, "s2");
    assert!(!acts[1].claim);
}

#[test]
fn an_updated_notification_does_not_show_an_earlier_read_failure() {
    let (mut rig, server) = rig(noon(), vec![unread("a", "important")]);
    wait_badge(&mut rig, "1");
    open_panel(&mut rig);
    server.hold(true);
    server.fail_next(RequestError::new("the store is read-only"));
    rig.click_label("title a");
    open_panel(&mut rig);
    server.upsert(note("a", "updated a", "important", &at(-1), false));
    rig.until_shown("updated a");
    server.hold(false);
    answered(&mut rig, 1);
    assert!(
        rig.rect_of("Could not mark read: the store is read-only")
            .is_none()
    );
}

#[test]
fn a_held_request_is_not_sent_twice() {
    let (mut rig, server) = rig(noon(), vec![unread("a", "important")]);
    wait_badge(&mut rig, "1");
    open_panel(&mut rig);
    server.hold(true);
    rig.click_label("Approve");
    rig.settle("the request is pending", |desk| desk.inbox_pending() == 1);
    server.upsert(note("a", "updated a", "important", &at(-1), false));
    rig.until_shown("updated a");
    assert!(rig.rect_of("Sending").is_some());
    // the button is disabled while its request is in flight
    if let Some(p) = rig.center_of("Sending") {
        rig.click(p.x, p.y);
    }
    server.hold(false);
    answered(&mut rig, 1);
    assert_eq!(server.acts().len(), 1);
}

#[test]
fn escape_closes_the_panel_and_returns_the_keyboard() {
    use ev_host::{Key, Modifiers, code};
    let (mut rig, _server) = rig(noon(), vec![unread("a", "important")]);
    wait_badge(&mut rig, "1");
    rig.desk()
        .open_session(&ev_live::SessionKey::new("alpha", "fixture"));
    rig.settle("a tab", |desk| desk.feed().is_some());
    rig.cmd('l', code::L);
    rig.pump();
    assert!(rig.desk().keyboard_in_composer());
    open_panel(&mut rig);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.pump();
    assert!(!rig.desk().inbox_open(), "Escape closed the panel");
    assert!(
        rig.desk().keyboard_in_composer(),
        "the keyboard is back in the composer"
    );
}
