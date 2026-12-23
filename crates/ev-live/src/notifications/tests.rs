use std::sync::Arc;

use ev_client::{Notification, NotifySignal};
use tokio_util::sync::CancellationToken;

use super::{Msg, Notifications, State};

fn note(id: &str, minute: u32, read: bool, level: &str) -> Notification {
    serde_json::from_value(serde_json::json!({
        "id": id, "kind": "approval", "level": level, "title": format!("title {id}"),
        "created": format!("2026-10-24T09:{minute:02}:00Z"),
        "updated": format!("2026-10-24T09:{minute:02}:00Z"),
        "read": read,
    }))
    .expect("a notification")
}

fn on(machine: &str, signal: NotifySignal) -> Msg {
    Msg::Signal(machine.into(), signal, CancellationToken::new())
}

fn upsert(machine: &str, n: Notification) -> Msg {
    on(machine, NotifySignal::Upsert(Box::new(n)))
}

fn ids(snap: &Notifications) -> Vec<String> {
    snap.iter()
        .map(|e| format!("{}/{}", e.machine, e.notification.id))
        .collect()
}

#[test]
fn entries_are_unread_ones_newest_first_and_quiet_ones_do_not_count() {
    let mut state = State::default();
    state.apply(on(
        "m",
        NotifySignal::Snapshot(vec![
            note("old", 1, false, "normal"),
            note("done", 5, true, "normal"),
            note("quiet", 7, false, "quiet"),
            note("new", 9, false, "important"),
        ]),
    ));
    let snap = state.snapshot();
    assert_eq!(ids(&snap), ["m/new", "m/quiet", "m/old"]);
    assert_eq!((snap.len(), snap.unread()), (3, 2));
}

#[test]
fn an_upsert_moves_an_entry_and_reading_it_takes_it_out() {
    let mut state = State::default();
    state.apply(on(
        "m",
        NotifySignal::Snapshot(vec![
            note("a", 1, false, "normal"),
            note("b", 2, false, "normal"),
        ]),
    ));
    // a newer update of `a` moves it to the front
    state.apply(upsert("m", note("a", 3, false, "normal")));
    assert_eq!(ids(&state.snapshot()), ["m/a", "m/b"]);
    // the server says `a` is read: it leaves, the count falls
    state.apply(upsert("m", note("a", 3, true, "normal")));
    let snap = state.snapshot();
    assert_eq!((ids(&snap), snap.unread()), (vec!["m/b".to_owned()], 1));
    // unread again (a new state raises it again)
    state.apply(upsert("m", note("a", 4, false, "normal")));
    assert_eq!(state.snapshot().unread(), 2);
    // an upsert of an entry the snapshot never held, read, adds nothing
    state.apply(upsert("m", note("z", 5, true, "normal")));
    assert_eq!(state.snapshot().len(), 2);
    state.apply(on("m", NotifySignal::Remove("b".into())));
    state.apply(on("m", NotifySignal::Remove("never-seen".into())));
    let snap = state.snapshot();
    assert_eq!((ids(&snap), snap.unread()), (vec!["m/a".to_owned()], 1));
}

#[test]
fn a_level_change_moves_the_count() {
    let mut state = State::default();
    state.apply(upsert("m", note("a", 1, false, "normal")));
    assert_eq!(state.snapshot().unread(), 1);
    state.apply(upsert("m", note("a", 1, false, "quiet")));
    let snap = state.snapshot();
    assert_eq!((snap.len(), snap.unread()), (1, 0));
}

#[test]
fn a_machines_snapshot_replaces_its_entries_and_no_others() {
    let mut state = State::default();
    state.apply(on(
        "one",
        NotifySignal::Snapshot(vec![note("a", 1, false, "normal")]),
    ));
    state.apply(on(
        "two",
        NotifySignal::Snapshot(vec![note("a", 2, false, "normal")]),
    ));
    assert_eq!(
        ids(&state.snapshot()),
        ["two/a", "one/a"],
        "the same id on two machines"
    );
    state.apply(on(
        "one",
        NotifySignal::Snapshot(vec![note("b", 3, false, "normal")]),
    ));
    assert_eq!(ids(&state.snapshot()), ["one/b", "two/a"]);
    state.apply(Msg::Gone("one".into()));
    let snap = state.snapshot();
    assert_eq!((ids(&snap), snap.unread()), (vec!["two/a".to_owned()], 1));
}

#[test]
fn ties_in_time_order_by_machine_then_id() {
    let mut state = State::default();
    state.apply(upsert("m2", note("a", 1, false, "normal")));
    state.apply(upsert("m1", note("b", 1, false, "normal")));
    state.apply(upsert("m1", note("a", 1, false, "normal")));
    assert_eq!(ids(&state.snapshot()), ["m1/a", "m1/b", "m2/a"]);
}

#[test]
fn an_edit_shares_the_entries_it_did_not_touch() {
    let mut state = State::default();
    let all: Vec<_> = (0..500)
        .map(|i| note(&format!("n{i}"), i % 60, false, "normal"))
        .collect();
    state.apply(on("m", NotifySignal::Snapshot(all)));
    let before = state.snapshot();
    state.apply(upsert("m", note("n7", 59, false, "important")));
    let after = state.snapshot();
    assert_eq!(after.epoch(), before.epoch(), "edited, not rebuilt");
    let shared = after
        .iter()
        .filter(|e| e.notification.id != "n7")
        .filter(|e| before.iter().any(|b| Arc::ptr_eq(b, e)))
        .count();
    assert_eq!(shared, 499);
}

#[test]
fn since_counts_the_entries_updated_at_or_after_a_time() {
    let mut state = State::default();
    state.apply(on(
        "m",
        NotifySignal::Snapshot(vec![
            note("a", 10, false, "normal"),
            note("b", 20, false, "normal"),
            note("c", 30, false, "normal"),
        ]),
    ));
    let at = |minute: u32| {
        format!("2026-10-24T09:{minute:02}:00Z")
            .parse()
            .expect("a time")
    };
    let snap = state.snapshot();
    assert_eq!(snap.since(at(5)), 3);
    assert_eq!(snap.since(at(20)), 2);
    assert_eq!(snap.since(at(31)), 0);
}

#[test]
fn what_a_stopped_watch_sends_late_is_dropped() {
    let mut state = State::default();
    let list = || NotifySignal::Snapshot(vec![note("a", 1, false, "normal")]);
    let watch = CancellationToken::new();
    state.apply(Msg::Signal("one".into(), list(), watch.clone()));
    assert_eq!(state.snapshot().len(), 1);
    watch.cancel();
    state.apply(Msg::Gone("one".into()));
    state.apply(Msg::Signal("one".into(), list(), watch));
    assert!(state.snapshot().is_empty());
    // the machine is followed again
    state.apply(on("one", list()));
    assert_eq!(state.snapshot().len(), 1);
}
