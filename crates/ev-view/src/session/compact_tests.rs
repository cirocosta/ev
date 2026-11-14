//! Compact mode across streaming, sessions, and restarts.

use ev_gui::{AppContext as _, Entity, TestAppContext};
use ev_protocol::Event;
use serde_json::Value;

use super::rows::{Folds, Row};
use super::{Key, SessionView};
use crate::layout::Panes;

/// `diff_session`'s turn again, under other ids, after `last` events.
fn second_turn(last: u64) -> Vec<Event> {
    let events = super::fixture::diff_session(3, 1);
    events[1..]
        .iter()
        .enumerate()
        .map(|(i, event)| {
            let text = serde_json::to_string(event).unwrap();
            let text = (text.replace("\"t\"", "\"t2\"").replace("\"i\"", "\"i2\""))
                .replace("\"c0\"", "\"d0\"")
                .replace("\"c1\"", "\"d1\"")
                .replace("\"c2\"", "\"d2\"");
            let mut value: Value = serde_json::from_str(&text).unwrap();
            value["seq"] = (last + 1 + i as u64).into();
            serde_json::from_value(value).unwrap()
        })
        .collect()
}

fn nested(view: &SessionView) -> usize {
    (view.rows.iter())
        .filter(|(row, _)| matches!(row, Row::Nested(..)))
        .count()
}

/// A view of `turns` copies of one turn of three edits, all open.
fn turns(turns: usize, cx: &mut TestAppContext) -> Entity<SessionView> {
    cx.new(|cx| {
        let mut view = crate::session::closed_view("m", "s", cx);
        view.transcript = ev_protocol::Transcript::from_events(&super::fixture::diff_session(3, 1));
        let turn = view.transcript.entries[0].clone();
        view.transcript.entries = vec![turn; turns];
        view.folds.open.extend(0..turns);
        view.relayout(true);
        view
    })
}

#[ev_gui::test]
fn streamed_groups_and_new_turns_start_collapsed(cx: &mut TestAppContext) {
    cx.update(|cx| Panes::set_compact(true, cx));
    cx.new(|cx| {
        let mut view = crate::session::closed_view("m", "s", cx);
        assert!(
            view.folds.compact,
            "a newly opened conversation follows the mode"
        );
        let first = super::fixture::diff_session(3, 1);
        let last = first.last().unwrap().seq;
        for event in first.into_iter().chain(second_turn(last)) {
            view.apply(super::fixture::batch(vec![event]), cx);
            view.folds.open.extend(view.turn_entries());
            view.relayout(false);
            let keys = view.activity_keys();
            assert!(keys.iter().all(|key| view.folds.activity_collapsed(*key)));
            assert_eq!(nested(&view), 0, "a streamed group opened");
        }
        let keys = view.activity_keys();
        assert_eq!(
            keys.iter().map(|key| key.entry).collect::<Vec<_>>(),
            [0, 1],
            "one group per turn"
        );
        assert!(view.folds.activities.is_empty(), "nothing was inserted");
        // an answer still shows in full while its groups are collapsed.
        assert!(
            view.rows
                .iter()
                .any(|(row, _)| matches!(row, Row::Item(1, _)))
        );
        view.toggle_compact(cx);
        assert!(nested(&view) > 0);
        view
    });
}

#[ev_gui::test]
fn other_sessions_follow_the_mode_and_keep_their_groups_on_release(cx: &mut TestAppContext) {
    let (a, b) = (turns(3, cx), turns(3, cx));
    a.update(cx, SessionView::toggle_compact);
    cx.run_until_parked();
    let keys = b.read_with(cx, |b, _| b.activity_keys());
    assert_eq!(keys.len(), 3);
    b.read_with(cx, |b, _| {
        assert!(b.folds.compact && b.folds.activities.is_empty());
        assert!(keys.iter().all(|key| b.folds.activity_collapsed(*key)));
        assert_eq!(nested(b), 0);
    });
    // a jump in one session opens its group and leaves the mode on.
    b.update(cx, |b, cx| b.jump((1, 1), cx));
    cx.run_until_parked();
    b.read_with(cx, |b, cx| {
        assert!(b.folds.compact && Panes::of(cx).compact.on());
        assert!(!b.folds.activity_collapsed(keys[1]));
    });
    // opening a group by hand in the other session ends the mode; what
    // shows here stays, and later groups start open.
    let opened = a.read_with(cx, |a, _| a.activity_keys()[2]);
    a.update(cx, |a, cx| a.toggle_activity(opened, cx));
    cx.run_until_parked();
    b.read_with(cx, |b, cx| {
        assert!(!Panes::of(cx).compact.on() && !b.folds.compact);
        assert!(b.folds.activity_collapsed(keys[0]));
        assert!(!b.folds.activity_collapsed(keys[1]));
        assert!(b.folds.activity_collapsed(keys[2]));
        assert!(!b.folds.activity_collapsed(Key::top(3, 1)));
    });
    a.read_with(cx, |a, _| {
        let keys = a.activity_keys();
        assert!(a.folds.activity_collapsed(keys[0]) && a.folds.activity_collapsed(keys[1]));
        assert!(!a.folds.activity_collapsed(keys[2]));
    });
    // the toggle off, unlike a release, opens every group everywhere.
    b.update(cx, SessionView::toggle_compact);
    cx.run_until_parked();
    a.read_with(cx, |a, _| {
        assert!(a.folds.compact && a.folds.activities.is_empty());
    });
    b.update(cx, SessionView::toggle_compact);
    cx.run_until_parked();
    for view in [&a, &b] {
        view.read_with(cx, |view, _| {
            assert!(!view.folds.compact);
            let keys = view.activity_keys();
            assert!(keys.iter().all(|key| !view.folds.activity_collapsed(*key)));
        });
    }
}

#[ev_gui::test]
fn restored_folds_follow_the_mode_they_were_saved_under(cx: &mut TestAppContext) {
    let view = turns(2, cx);
    let saved = |compact: bool| {
        let mut folds = Folds {
            compact,
            ..Folds::default()
        };
        folds.open.extend([0, 1]);
        folds.activities.insert(Key::top(0, 1));
        super::local::LocalState {
            folds,
            ..Default::default()
        }
    };
    cx.update(|cx| Panes::set_compact(true, cx));
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        view.replayed = true;
        // saved before the mode, or while it was off: its exception no
        // longer applies and every group follows the mode.
        view.restore_local(saved(false), "", cx);
        assert!(view.folds.compact && view.folds.activities.is_empty());
        assert!(view.folds.activity_collapsed(Key::top(0, 1)));
        // saved under the same mode: the reader's exception stays.
        view.restore_local(saved(true), "", cx);
        assert!(view.folds.compact);
        assert!(!view.folds.activity_collapsed(Key::top(0, 1)));
        assert!(view.folds.activity_collapsed(Key::top(1, 1)));
    });
}

#[ev_gui::test]
fn showcase_expansion_opens_groups_under_compact(cx: &mut TestAppContext) {
    let view = turns(2, cx);
    view.update(cx, SessionView::toggle_compact);
    view.update(cx, |view, cx| {
        view.showcase_expand(true, cx);
        assert!(view.folds.compact, "expanding is no release");
        let keys = view.activity_keys();
        assert!(keys.iter().all(|key| !view.folds.activity_collapsed(*key)));
        assert!(nested(view) > 0);
    });
}

/// folds saved with a collapsed group, before the mode existed.
fn saved_off(view: &SessionView) -> super::local::LocalState {
    let mut folds = Folds {
        open: view.folds.open.clone(),
        ..Folds::default()
    };
    folds.activities.insert(Key::top(0, 1));
    super::local::LocalState {
        folds,
        ..Default::default()
    }
}

#[ev_gui::test]
fn toggling_clears_exceptions_of_a_restore_still_to_land(cx: &mut TestAppContext) {
    cx.update(|cx| Panes::set_compact(true, cx));
    let view = turns(2, cx);
    view.update(cx, |view, cx| {
        // the replay has not ended, so the saved folds wait.
        view.replayed = false;
        view.restore_local(saved_off(view), "", cx);
        assert!(view.restore_anchor.is_some());
        view.toggle_compact(cx);
        assert!(!view.folds.compact);
        view.replayed = true;
        view.apply_restored_anchor(cx);
        let keys = view.activity_keys();
        assert!(
            keys.iter().all(|key| !view.folds.activity_collapsed(*key)),
            "turning compact off opens every group, saved ones too"
        );
    });
}

#[ev_gui::test]
fn a_release_keeps_the_group_open_in_restores_still_to_land(cx: &mut TestAppContext) {
    let view = turns(3, cx);
    view.update(cx, SessionView::toggle_compact);
    view.update(cx, |view, cx| {
        let saved = super::local::LocalState {
            folds: view.folds.clone(),
            ..Default::default()
        };
        view.replayed = false;
        view.restore_local(saved, "", cx);
        view.search.restore = Some((
            super::search_ui::Reading {
                folds: view.folds.clone(),
                top: ev_gui::ListOffset::default(),
                row: None,
                tail: false,
                intent_generation: 0,
            },
            0,
        ));
        let keys = view.activity_keys();
        view.toggle_activity(keys[1], cx);
        let reading = &view.search.restore.as_ref().unwrap().0.folds;
        assert!(!reading.compact && !reading.activity_collapsed(keys[1]));
        assert!(reading.activity_collapsed(keys[0]) && reading.activity_collapsed(keys[2]));
        view.replayed = true;
        view.apply_restored_anchor(cx);
        assert!(!view.folds.compact);
        assert!(
            !view.folds.activity_collapsed(keys[1]),
            "the restore closed it again"
        );
        assert!(view.folds.activity_collapsed(keys[0]) && view.folds.activity_collapsed(keys[2]));
    });
}
