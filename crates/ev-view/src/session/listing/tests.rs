use ev_gui::AppContext as _;

use super::super::rows::{Step, TestRow};
use super::*;

/// A view fed a recorded fixture, as its replay shows it.
fn with_fixture(name: &str, check: impl FnOnce(&mut SessionView, &mut Context<SessionView>)) {
    let path = format!(
        "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    let batch = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| {
            let e = serde_json::from_str(line).unwrap();
            crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(e)))
        })
        .collect();
    let mut cx = ev_gui::TestAppContext::single();
    cx.new(|cx| {
        let mut view = crate::session::closed_view("test", "test", cx);
        view.apply(batch, cx);
        check(&mut view, cx);
        view
    });
}

/// A disclosure shows only in rows, so it draws the transcript and reuses
/// the bar, the inspector and the box. A child it follows shows in the
/// inspector too.
#[ev_gui::test]
fn fold_toggles_draw_only_the_rows_they_change(cx: &mut ev_gui::TestAppContext) {
    type Toggle = fn(&mut SessionView, &mut Context<SessionView>);
    let batch = crate::session::batch(super::super::fixture::diff_session(2, 1));
    let (view, cx) = cx.add_window_view(move |_, cx| {
        let mut view = crate::session::test_view("test", "test", cx);
        view.apply(batch, cx);
        view.folds.open.extend(view.turn_entries());
        view.relayout(true);
        view
    });
    // the box keeps the height it measured on the frame after its first.
    view.update(cx, |view, cx| view.panes.redraw_transcript(cx));
    cx.run_until_parked();
    let drawn = |view: &ev_gui::Entity<SessionView>, cx: &mut ev_gui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            (
                view.panes.chrome_renders(cx),
                view.panes.composer_renders(cx),
                view.panes.transcript_renders(cx),
            )
        })
    };
    let toggles: [(&str, Toggle); 13] = [
        ("toggle", |v, cx| v.toggle(Key::top(0, 1), cx)),
        ("text", |v, cx| {
            v.text_disclosure_changed(Key::top(0, 1), cx);
        }),
        ("full", |v, cx| v.toggle_full(Key::top(0, 1), cx)),
        ("program", |v, cx| {
            v.inspect_program(Key::top(0, 1), true, cx);
        }),
        ("mcp", |v, cx| v.toggle_mcp_section(Key::top(0, 1), 0, cx)),
        ("raw", |v, cx| v.toggle_raw(Key::top(0, 1), cx)),
        ("source", |v, cx| v.toggle_source(Key::top(0, 1), 1, cx)),
        ("plan", |v, cx| v.toggle_plan(Key::top(0, 1), cx)),
        ("test", |v, cx| {
            let row = TestRow {
                entry: 0,
                item: 1,
                file: 0,
                case: None,
                nested: false,
            };
            v.toggle_test(row, cx);
        }),
        ("setup", |v, cx| v.toggle_setup(0, cx)),
        ("activity", |v, cx| v.toggle_activity(Key::top(0, 1), cx)),
        ("turn", |v, cx| v.toggle_turn(0, cx)),
        ("fold all", |v, cx| v.fold_all(false, cx)),
    ];
    for (name, toggle) in toggles {
        let (chrome, boxed, rows) = drawn(&view, cx);
        view.update(cx, toggle);
        cx.run_until_parked();
        let after = drawn(&view, cx);
        assert_eq!(
            (after.0, after.1),
            (chrome, boxed),
            "{name} drew beyond the rows"
        );
        assert!(after.2 > rows, "{name} did not draw the rows");
    }

    let events: Vec<ev_protocol::Event> =
        include_str!("../../../../ev-protocol/tests/fixtures/subagent.jsonl")
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
    let (chrome, ..) = drawn(&view, cx);
    view.update(cx, |view, cx| {
        view.transcript = ev_protocol::Transcript::from_events(&events);
        view.relayout(true);
        let call = view
            .transcript
            .entries
            .iter()
            .enumerate()
            .find_map(|(e, entry)| {
                let Entry::Turn(turn) = entry else {
                    return None;
                };
                let child = |item: &Item| matches!(item, Item::Tool(t) if t.child.is_some());
                Some(Key::top(e, turn.items.iter().position(child)?))
            });
        view.toggle(call.expect("a call with a child"), cx);
        assert_eq!(view.children.len(), 1, "the child is followed");
    });
    cx.run_until_parked();
    let after = drawn(&view, cx).0;
    assert!(
        after.0 > chrome.0 && after.1 > chrome.1,
        "the chrome missed the child"
    );
}

#[test]
fn visible_turn_handles_empty_non_turn_rows_and_pending_tail() {
    with_fixture("shell", |view, _cx| {
        view.rows.clear();
        view.list.reset(0);
        assert_eq!(view.visible_turn(), None);
        view.transcript.entries = vec![view.transcript.entries[0].clone()];
        let time = chrono::Utc::now().fixed_offset();
        view.transcript
            .entries
            .push(Entry::Setup(Box::new(ev_protocol::Setup {
                start: time,
                end: None,
                repository: String::new(),
                base_ref: String::new(),
                path: String::new(),
                branch: String::new(),
                commit: String::new(),
                skills: vec![],
                instructions: String::new(),
                instruction_sources: vec![],
                failed: false,
                error: None,
            })));
        view.transcript
            .entries
            .push(Entry::Note(ev_protocol::Note::Discard {
                time,
                text: String::new(),
                reason: String::new(),
                input: String::new(),
            }));
        for row in [Row::Setup(1), Row::SetupDetails(1), Row::Note(2)] {
            view.rows = vec![(row, 0)];
            view.list.reset(1);
            assert_eq!(view.visible_turn(), None);
        }
        view.rows = vec![(Row::Turn(0), 0), (Row::TurnEnd(0), 0)];
        view.list.reset(2);
        view.list.scroll_to(ListOffset {
            item_ix: 2,
            offset_in_item: px(0.),
        });
        assert_eq!(view.visible_turn(), Some(0));
    });
}

#[test]
fn later_shell_completion_refreshes_an_earlier_activity_header() {
    with_fixture("shell", |view, _cx| {
        let events: Vec<ev_protocol::Event> =
            include_str!("../../../../ev-protocol/tests/fixtures/continuous-shell.jsonl")
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
        view.transcript = ev_protocol::Transcript::from_events(&events[..8]);
        view.folds = Folds::default();
        view.folds.open.insert(0);
        view.folds.activities.insert(Key::top(0, 2));
        view.folds.shells.insert(Key::top(0, 2));
        view.relayout(true);
        let ix = view
            .rows
            .iter()
            .position(|r| r.0 == Row::Activity(0, 2))
            .unwrap();
        let before = view.rows[ix].1;
        for event in &events[8..] {
            view.transcript.push(event);
        }
        view.refresh_terminal_entry(0);
        assert_ne!(view.rows[ix].1, before);
        assert!(view.folds.activities.contains(&Key::top(0, 2)));
    });
}

#[test]
fn activity_folds_reveal_compact_and_child_collapse_anchor() {
    with_fixture("shell", |view, cx| {
        install_child(view, 5);
        let Entry::Turn(turn) = &mut view.transcript.entries[0] else {
            panic!("turn")
        };
        turn.items.insert(2, turn.items[1].clone());
        let parent = Key::top(0, 1);
        let child = Key::child((0, 1), 0, 1);
        view.relayout(false);
        let nested = Row::Child((0, 1), Step::Nested(0, 2));
        let item_ix = view.rows.iter().position(|r| r.0 == nested).unwrap();
        view.list.scroll_to(ListOffset {
            item_ix,
            offset_in_item: px(5.),
        });
        view.toggle_activity(child, cx);
        assert_eq!(
            view.rows[view.list.logical_scroll_top().item_ix].0,
            super::super::rows::activity_header(child)
        );
        assert!(!view.rows.iter().any(|r| r.0 == nested));
        view.toggle_activity(child, cx);
        assert!(view.rows.iter().any(|r| r.0 == nested));
        let item_ix = view.rows.iter().position(|r| r.0 == nested).unwrap();
        view.list.scroll_to(ListOffset {
            item_ix,
            offset_in_item: px(5.),
        });
        view.at_tail.set(false);
        view.toggle_compact(cx);
        assert_eq!(
            view.rows[view.list.logical_scroll_top().item_ix].0,
            super::super::rows::activity_header(parent)
        );
        assert!(view.folds.activity_collapsed(parent));
        assert!(view.folds.activity_collapsed(child));
        view.relayout_after_events(false, 0);
        assert!(view.folds.activity_collapsed(parent));
        // a jump opens its group and leaves the mode on.
        view.reveal((0, 1), cx);
        assert!(view.folds.compact);
        assert!(crate::layout::Panes::of(cx).compact);
        assert!(!view.folds.activity_collapsed(parent));
        assert!(view.folds.activity_collapsed(child));
        view.toggle_compact(cx);
        assert!(!view.folds.compact && view.folds.activities.is_empty());
    });
}

#[test]
fn compact_preserves_turns_outputs_and_answers() {
    with_fixture("shell", |view, cx| {
        view.transcript =
            ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(5, 1));
        let turn = view.transcript.entries[0].clone();
        view.transcript.entries = vec![turn; 3];
        view.folds = Folds::default();
        view.folds.open.extend([0, 1]);
        view.folds.calls.insert(Key::top(0, 2));
        view.rows.clear();
        view.relayout(true);
        let open = view.folds.open.clone();
        let calls = view.folds.calls.clone();
        let answers = |view: &SessionView| {
            view.rows
                .iter()
                .filter(|(row, _)| {
                    matches!(row, Row::Item(e, i)
                        if matches!(view.transcript.item(*e, *i), Some(Item::Assistant { .. })))
                })
                .count()
        };
        let shown = answers(view);
        assert!(shown > 0);
        view.toggle_compact(cx);
        assert_eq!(view.activity_keys().len(), 3);
        assert!(
            view.activity_keys()
                .iter()
                .all(|key| view.folds.activity_collapsed(*key))
        );
        assert_eq!((&view.folds.open, &view.folds.calls), (&open, &calls));
        assert_eq!(answers(view), shown, "compact never hides an answer");
        // whole-turn folding stays its own: `/fold` and `/unfold`.
        view.fold_command(true, cx);
        assert!(view.folds.open.is_empty() && view.folds.compact);
        view.fold_command(false, cx);
        assert_eq!(view.folds.open.len(), 3);
        assert!(view.folds.compact);
        view.toggle_compact(cx);
        assert_eq!(view.folds.calls, calls);
        assert!(
            view.activity_keys()
                .iter()
                .all(|key| !view.folds.activity_collapsed(*key))
        );
    });
}

#[test]
fn compact_keeps_the_later_group_in_view() {
    with_fixture("shell", |view, cx| {
        view.transcript =
            ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(5, 1));
        let turn = view.transcript.entries[0].clone();
        view.transcript.entries = vec![turn; 3];
        view.folds = Folds::default();
        view.folds.open.extend(0..3);
        view.relayout(false);
        let nested = view
            .rows
            .iter()
            .position(|(r, _)| *r == Row::Nested(2, 2))
            .unwrap();
        view.list.scroll_to(ListOffset {
            item_ix: nested,
            offset_in_item: px(3.),
        });
        view.at_tail.set(false);
        view.toggle_compact(cx);
        assert_eq!(
            view.rows[view.list.logical_scroll_top().item_ix].0,
            Row::Activity(2, 1)
        );
    });
}

#[test]
fn loaded_child_activity_follows_the_mode() {
    with_fixture("shell", |view, cx| {
        view.toggle_compact(cx);
        install_child(view, 5);
        let child = Key::child((0, 1), 0, 1);
        assert!(view.folds.activities.is_empty(), "nothing was inserted");
        assert!(view.folds.activity_collapsed(child));
        assert!(
            !view
                .rows
                .iter()
                .any(|r| r.0 == Row::Child((0, 1), Step::Nested(0, 2)))
        );
        assert!(view.folds.open.contains(&0));
        assert!(view.folds.calls.contains(&Key::top(0, 1)));
        view.toggle_compact(cx);
        assert!(!view.folds.activity_collapsed(child));
        assert!(
            view.rows
                .iter()
                .any(|r| r.0 == Row::Child((0, 1), Step::Nested(0, 2)))
        );
    });
}

#[test]
fn opening_a_group_by_hand_releases_compact_and_keeps_the_others() {
    with_fixture("shell", |view, cx| {
        view.transcript =
            ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(5, 1));
        let turn = view.transcript.entries[0].clone();
        view.transcript.entries = vec![turn; 3];
        view.folds = Folds::default();
        view.folds.open.extend(0..3);
        view.relayout(false);
        view.toggle_compact(cx);
        let keys = view.activity_keys();
        assert_eq!(keys.len(), 3);
        view.toggle_activity(keys[1], cx);
        let panes = crate::layout::Panes::of(cx);
        assert!(
            !panes.compact && panes.compact_released,
            "released, and saved off"
        );
        assert!(!view.folds.compact);
        assert!(!view.folds.activity_collapsed(keys[1]));
        assert!(view.folds.activity_collapsed(keys[0]));
        assert!(view.folds.activity_collapsed(keys[2]));
        // a later turn's group starts open.
        let turn = view.transcript.entries[0].clone();
        view.transcript.entries.push(turn);
        view.folds.open.insert(3);
        view.relayout(false);
        assert!(!view.folds.activity_collapsed(Key::top(3, 1)));
        assert!(view.rows.iter().any(|(r, _)| *r == Row::Nested(3, 2)));
        // the toggle again collapses every group, then opens every one.
        view.toggle_compact(cx);
        assert!(view.folds.activities.is_empty());
        view.toggle_compact(cx);
        assert!(
            view.activity_keys()
                .iter()
                .all(|key| !view.folds.activity_collapsed(*key))
        );
    });
}

/// A child's batch lays out only the entries from its call on, and
/// leaves the rows a layout of every entry would.
#[test]
fn a_child_batch_leaves_the_rows_of_a_full_layout() {
    with_fixture("shell", |view, cx| {
        install_child(view, 3);
        let turn = view.transcript.entries[0].clone();
        view.transcript.entries = vec![turn; 4];
        view.folds.open.extend(0..4);
        // the child of a later turn's call, with turns on both sides.
        let call = (2, 1);
        let mut child = view.children.remove(&(0, 1)).unwrap();
        view.folds.calls.remove(&Key::top(0, 1));
        view.folds.calls.insert(Key::top(call.0, call.1));
        // the child's turn is still running: its last events follow.
        let mut events = super::super::fixture::diff_session(3, 1);
        let rest = events.split_off(events.len() - 2);
        child.transcript = ev_protocol::Transcript::from_events(&events);
        view.children.insert(call, child);
        view.relayout(true);
        let kept = view
            .rows
            .partition_point(|(row, _)| row_entry(*row) < call.0);
        assert!(kept > 0, "the turns before the call keep their rows");
        assert!(
            view.rows
                .iter()
                .any(|(row, _)| matches!(row, Row::Child(c, _) if *c == call)),
            "the child's rows show"
        );
        let before = view.rows.clone();
        let batch = crate::session::batch(rest);
        view.child_changed(call, batch, cx);
        assert_ne!(view.rows, before, "the child's rows changed");
        let narrow = view.rows.clone();
        view.relayout(false);
        assert_eq!(view.rows, narrow);
    });
}

#[test]
fn closed_histories_do_not_prime_the_failure_cache() {
    with_fixture("shell", |view, _cx| {
        install_child(view, 40);
        let turn = view.children[&(0, 1)].transcript.entries[0].clone();
        view.transcript.entries = vec![turn.clone(); 100];
        view.children.get_mut(&(0, 1)).unwrap().transcript.entries = vec![turn; 100];
        view.folds = Folds::default();
        view.rows.clear();
        view.tool_views.clear();
        view.relayout(true);
        assert_eq!(view.tool_views.failure_cache_size(), 0);
        view.relayout(false);
        view.relayout_from(false, 50);
        assert_eq!(view.tool_views.failure_cache_size(), 0);
    });
}

#[test]
fn child_reset_replays_its_rows() {
    with_fixture("shell", |view, cx| {
        let call = (0, 1);
        install_child(view, 4);
        view.relayout(false);
        view.child_changed(
            call,
            vec![crate::feed::Followed::Signal(ev_client::Signal::Reset)],
            cx,
        );
        let replay = crate::session::batch(super::super::fixture::diff_session(4, 1));
        view.child_changed(call, replay, cx);
        assert!(
            view.rows
                .iter()
                .any(|row| row.0 == Row::Child(call, Step::Nested(0, 2)))
        );
    });
}

#[test]
fn later_call_preserves_an_explicitly_opened_call() {
    with_fixture("shell", |view, cx| {
        let mut complete =
            ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(4, 1));
        complete.state.session.cwd = "/elsewhere".into();
        view.transcript = complete.clone();
        let Entry::Turn(turn) = &mut view.transcript.entries[0] else {
            panic!("turn")
        };
        turn.items.truncate(4);
        view.folds = Folds::default();
        view.folds.open.insert(0);
        view.rows.clear();
        view.relayout(true);
        view.toggle(Key::top(0, 2), cx);
        assert!(view.rows.iter().any(|r| r.0 == Row::Nested(0, 2)));
        view.transcript = complete;
        view.relayout_from(false, 0);
        assert!(view.rows.iter().any(|r| r.0 == Row::Nested(0, 2)));
        view.toggle_activity(Key::top(0, 1), cx);
        assert!(
            !view.rows.iter().any(|r| r.0 == Row::Nested(0, 2)),
            "an explicit collapse must still work"
        );
    });
}

#[test]
fn later_call_preserves_the_scrolled_call_and_offset() {
    with_fixture("shell", |view, _cx| {
        let complete =
            ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(4, 1));
        view.transcript = complete.clone();
        let Entry::Turn(turn) = &mut view.transcript.entries[0] else {
            panic!("turn")
        };
        turn.items.truncate(4);
        view.folds = Folds::default();
        view.folds.open.insert(0);
        view.rows.clear();
        view.relayout(true);
        let item_ix = view
            .rows
            .iter()
            .position(|r| r.0 == Row::Nested(0, 2))
            .unwrap();
        view.list.scroll_to(ListOffset {
            item_ix,
            offset_in_item: px(7.),
        });
        view.transcript = complete;
        view.relayout_from(false, 0);
        let top = view.list.logical_scroll_top();
        assert_eq!(view.rows[top.item_ix].0, Row::Nested(0, 2));
        assert_eq!(top.offset_in_item, px(7.));
    });
}

#[test]
fn singleton_promotion_and_demotion_keep_open_details_and_reader_offset() {
    with_fixture("shell", |view, _cx| {
        view.transcript =
            ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(1, 1));
        view.transcript.state.session.cwd = "/elsewhere".into();
        view.folds = Folds::default();
        view.folds.open.insert(0);
        view.folds.calls.insert(Key::top(0, 1));
        view.tool_views.clear();
        view.relayout(true);
        assert!(!view.rows.iter().any(|r| matches!(r.0, Row::Activity(..))));
        assert!(
            view.rows
                .iter()
                .any(|r| matches!(r.0, Row::Diff(d) if !d.nested))
        );
        let item_ix = view
            .rows
            .iter()
            .position(|r| r.0 == Row::Item(0, 1))
            .unwrap();
        view.list.scroll_to(ListOffset {
            item_ix,
            offset_in_item: px(7.),
        });
        let original = view.transcript.clone();
        let Entry::Turn(turn) = &mut view.transcript.entries[0] else {
            panic!("turn")
        };
        turn.items.insert(2, turn.items[1].clone());
        view.relayout_after_events(false, 0);
        let top = view.list.logical_scroll_top();
        assert_eq!(view.rows[top.item_ix].0, Row::Nested(0, 1));
        assert_eq!(top.offset_in_item, px(7.));
        assert!(view.folds.calls.contains(&Key::top(0, 1)));
        assert!(
            view.rows
                .iter()
                .any(|r| matches!(r.0, Row::Diff(d) if d.nested))
        );
        view.transcript = original;
        view.relayout_after_events(false, 0);
        let top = view.list.logical_scroll_top();
        assert_eq!(view.rows[top.item_ix].0, Row::Item(0, 1));
        assert_eq!(top.offset_in_item, px(7.));
        assert!(view.folds.calls.contains(&Key::top(0, 1)));
    });
}

#[test]
fn singleton_parent_keeps_child_group_independent() {
    with_fixture("shell", |view, cx| {
        install_child(view, 2);
        let parent = Key::top(0, 1);
        let child = Key::child((0, 1), 0, 1);
        assert!(view.rows.iter().any(|r| r.0 == Row::Item(0, 1)));
        assert!(!view.rows.iter().any(|r| r.0 == Row::Activity(0, 1)));
        assert!(
            view.rows
                .iter()
                .any(|r| r.0 == Row::Child((0, 1), Step::Activity(0, 1)))
        );
        view.folds.activities.insert(parent);
        view.relayout(false);
        assert!(view.rows.iter().any(|r| r.0 == Row::Item(0, 1)));
        view.toggle_activity(child, cx);
        assert!(view.rows.iter().any(|r| r.0 == Row::Item(0, 1)));
        assert!(
            !view
                .rows
                .iter()
                .any(|r| r.0 == Row::Child((0, 1), Step::Nested(0, 1)))
        );
        assert!(view.folds.activities.contains(&parent));
    });
}

#[test]
fn output_subrows_keep_their_anchor_when_indentation_changes() {
    let test = TestRow {
        entry: 0,
        item: 2,
        file: 1,
        case: Some(3),
        nested: false,
    };
    let nested = TestRow {
        nested: true,
        ..test
    };
    assert!(same_call(Row::Test(test), Row::Test(nested)));
    assert!(!same_call(
        Row::Test(test),
        Row::Test(TestRow { file: 2, ..nested })
    ));
}

fn install_child(view: &mut SessionView, count: usize) {
    let call = (0, 1);
    let mut events = super::super::fixture::diff_session(1, 1);
    let spawn = events
        .iter_mut()
        .find_map(|e| e.message.as_mut()?.tool_calls.first_mut())
        .unwrap();
    spawn.name = "subagent".into();
    spawn.arguments = serde_json::json!({"machine": "local", "session": "child"});
    view.transcript = ev_protocol::Transcript::from_events(&events);
    let mut child = crate::subagent::Child::new("local".into(), "child".into());
    child.transcript =
        ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(count, 1));
    child.transcript.state.session.cwd = "/elsewhere".into();
    view.children.insert(call, child);
    view.folds = Folds {
        compact: view.folds.compact,
        ..Folds::default()
    };
    view.folds.open.insert(0);
    view.folds.calls.insert(Key::top(0, 1));
    view.rows.clear();
    view.relayout(true);
}

#[test]
fn later_child_call_preserves_open_output_and_explicit_collapse() {
    with_fixture("shell", |view, cx| {
        let call = (0, 1);
        install_child(view, 3);
        view.folds.calls.insert(Key::child(call, 0, 2));
        view.relayout_from(false, 0);
        assert!(
            view.rows
                .iter()
                .any(|r| r.0 == Row::Child(call, Step::Nested(0, 2)))
        );
        view.children.get_mut(&call).unwrap().transcript =
            ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(4, 1));
        view.relayout_from(false, 0);
        assert!(
            view.rows
                .iter()
                .any(|r| r.0 == Row::Child(call, Step::Nested(0, 2)))
        );
        view.toggle_activity(Key::child(call, 0, 1), cx);
        assert!(
            !view
                .rows
                .iter()
                .any(|r| r.0 == Row::Child(call, Step::Nested(0, 2)))
        );
        assert!(view.folds.calls.contains(&Key::child(call, 0, 2)));
    });
}

#[test]
fn later_child_call_preserves_scrolled_call_offset() {
    with_fixture("shell", |view, _cx| {
        let call = (0, 1);
        install_child(view, 3);
        let item_ix = view
            .rows
            .iter()
            .position(|r| r.0 == Row::Child(call, Step::Nested(0, 2)))
            .unwrap();
        view.list.scroll_to(ListOffset {
            item_ix,
            offset_in_item: px(7.),
        });
        view.children.get_mut(&call).unwrap().transcript =
            ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(4, 1));
        view.relayout_from(false, 0);
        let top = view.list.logical_scroll_top();
        assert_eq!(
            view.rows[top.item_ix].0,
            Row::Child(call, Step::Nested(0, 2))
        );
        assert_eq!(top.offset_in_item, px(7.));
        assert!(!same_call(
            Row::Child(call, Step::Nested(0, 2)),
            Row::Child((0, 2), Step::Nested(0, 2))
        ));
    });
}

#[test]
fn failure_keeps_child_activity_calls_visible() {
    with_fixture("shell", |view, cx| {
        let call = (0, 1);
        install_child(view, 9);
        let Entry::Turn(turn) = &mut view.children.get_mut(&call).unwrap().transcript.entries[0]
        else {
            panic!("child turn")
        };
        let Item::Tool(tool) = &mut turn.items[5] else {
            panic!("child call")
        };
        let mut result = tool.result.take().unwrap();
        view.tool_views.clear();
        view.relayout_from(false, 0);
        let Entry::Turn(turn) = &mut view.children.get_mut(&call).unwrap().transcript.entries[0]
        else {
            panic!("child turn")
        };
        let Item::Tool(tool) = &mut turn.items[5] else {
            panic!("child call")
        };
        result.failed = true;
        tool.result = Some(result);
        view.relayout_from(false, 0);
        assert!(!view.folds.activities.contains(&Key::child(call, 0, 1)));
        for item in [1, 4, 6, 9] {
            assert!(
                view.rows
                    .iter()
                    .any(|r| r.0 == Row::Child(call, Step::Nested(0, item)))
            );
        }
        view.toggle_activity(Key::child(call, 0, 1), cx);
        assert!(
            !view
                .rows
                .iter()
                .any(|r| r.0 == Row::Child(call, Step::Nested(0, 6)))
        );
    });
}

#[test]
fn program_mode_selection_is_idempotent_independent_and_invalidates_height() {
    with_fixture("shell", |view, cx| {
        let key = Key::top(0, 1);
        let other = Key::child((0, 1), 0, 1);
        view.inspect_program(key, true, cx);
        let source = shape(
            &view.transcript,
            &view.folds,
            &view.children,
            Row::Nested(0, 1),
        );
        view.inspect_program(key, true, cx);
        assert!(view.folds.calls.contains(&key));
        assert!(view.folds.raw.contains(&key));
        assert!(!view.folds.raw.contains(&other));
        assert_eq!(
            shape(
                &view.transcript,
                &view.folds,
                &view.children,
                Row::Nested(0, 1)
            ),
            source
        );
        view.inspect_program(key, false, cx);
        assert!(view.folds.calls.contains(&key));
        assert!(!view.folds.raw.contains(&key));
        assert_ne!(
            shape(
                &view.transcript,
                &view.folds,
                &view.children,
                Row::Nested(0, 1)
            ),
            source
        );
        view.inspect_program(other, true, cx);
        assert!(!view.folds.raw.contains(&key));
        assert!(view.folds.raw.contains(&other));
    });
}

#[test]
fn raw_and_full_toggles_are_independent_per_key() {
    with_fixture("shell", |view, cx| {
        let key = view
            .transcript
            .entries
            .iter()
            .enumerate()
            .find_map(|(entry, e)| match e {
                Entry::Turn(turn) => turn
                    .items
                    .iter()
                    .position(|item| matches!(item, Item::Tool(_)))
                    .map(|item| Key::top(entry, item)),
                _ => None,
            })
            .expect("shell call");
        let other = Key::child((key.entry, key.item), key.entry, key.item);
        let row = Row::Item(key.entry, key.item);
        let original = shape(&view.transcript, &view.folds, &view.children, row);
        view.toggle_raw(key, cx);
        let raw = shape(&view.transcript, &view.folds, &view.children, row);
        assert_ne!(raw, original, "raw output must invalidate measurement");
        assert!(!view.folds.full.contains(&key));
        assert!(!view.folds.raw.contains(&other));
        view.toggle_full(key, cx);
        assert!(view.folds.raw.contains(&key));
        assert_ne!(
            shape(&view.transcript, &view.folds, &view.children, row),
            raw
        );
        view.toggle_raw(key, cx);
        assert!(view.folds.full.contains(&key));
        assert!(!view.folds.raw.contains(&key));
        view.toggle_raw(other, cx);
        assert!(!view.folds.raw.contains(&key));
        assert!(view.folds.raw.contains(&other));
    });
}

#[test]
fn jumping_to_a_grouped_edit_opens_its_diff() {
    for cwd in ["/w", "/elsewhere"] {
        with_fixture("shell", |view, cx| {
            view.transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(4, 1));
            view.transcript.state.session.cwd = cwd.into();
            view.folds = super::super::rows::Folds::default();
            view.tool_views.clear();
            view.relayout(false);
            view.jump((0, 2), cx);
            assert!(view.rows.iter().any(|(row, _)| *row == Row::Nested(0, 2)));
            assert!(
                view.rows
                    .iter()
                    .any(|(row, _)| matches!(row, Row::Diff(d) if d.item == 2)),
                "jump should open a diff from {cwd}"
            );
            view.toggle_activity(Key::top(0, 1), cx);
            assert!(!view.rows.iter().any(|(row, _)| matches!(row, Row::Diff(_))));
        });
    }
}

#[test]
fn streamed_edit_groups_match_replay_after_results_and_boundaries() {
    use crate::feed::Followed;
    use ev_client::Signal;
    use ev_protocol::Event;

    let signal = |event: Event| Followed::Signal(Signal::Event(Box::new(event)));
    let lines = |view: &SessionView| {
        let Entry::Turn(turn) = &view.transcript.entries[0] else {
            panic!("turn")
        };
        (1..=4)
            .map(|item| {
                let Item::Tool(tool) = &turn.items[item] else {
                    panic!("edit")
                };
                let shown = view.tool_view(Key::top(0, item), tool);
                let tools::Body::Diff(diff) = &shown.body else {
                    panic!("diff")
                };
                diff.lines.clone()
            })
            .collect::<Vec<_>>()
    };
    for attachment in [false, true] {
        with_fixture("shell", |view, cx| {
            let source = super::super::fixture::diff_session(4, 1);
            let mut events: Vec<_> = [0, 1, 2, 3, 4, 6, 8, 10, 5, 7, 9, 11, 12, 13]
                .into_iter()
                .map(|index| source[index].clone())
                .collect();
            if attachment {
                events[8].message.as_mut().unwrap().attachments = vec![ev_protocol::Attachment {
                    reference: "a".repeat(64),
                    name: "result.png".into(),
                    mime: "image/png".into(),
                    ..ev_protocol::Attachment::default()
                }];
            }
            for (index, event) in events.iter_mut().enumerate() {
                event.seq = (index + 1) as u64;
            }
            view.apply(vec![Followed::Signal(Signal::Reset)], cx);
            view.apply(events[..5].iter().cloned().map(signal).collect(), cx);
            view.apply(
                vec![signal(
                    serde_json::from_value(
                        serde_json::json!({"type":"live", "time":"2026-10-18T21:41:58Z"}),
                    )
                    .unwrap(),
                )],
                cx,
            );
            assert!(view.rows.iter().any(|(row, _)| *row == Row::Item(0, 1)));
            let Item::Tool(pending) = &view.transcript.turns().next().unwrap().items[1] else {
                panic!("edit")
            };
            let pending = view.tool_view(Key::top(0, 1), pending);
            view.apply(events[5..8].iter().cloned().map(signal).collect(), cx);
            assert!(view.rows.iter().any(|(row, _)| *row == Row::Activity(0, 1)));
            assert!(view.rows.iter().any(|(row, _)| matches!(row, Row::Diff(_))));
            assert_eq!(
                view.rows
                    .iter()
                    .filter(|(row, _)| matches!(row, Row::Nested(_, 1..=4)))
                    .count(),
                4
            );
            view.apply(events[8..].iter().cloned().map(signal).collect(), cx);
            let streamed_rows = view.rows.clone();
            let streamed_lines = lines(view);
            let tools::Body::Diff(pending) = &pending.body else {
                panic!("pending diff")
            };
            assert_ne!(
                pending.lines, streamed_lines[0],
                "the result replaces its pending preview"
            );
            assert!(
                view.rows
                    .iter()
                    .any(|(row, _)| matches!(row, Row::Activity(..)))
            );
            view.apply(vec![Followed::Signal(Signal::Reset)], cx);
            view.apply(events.into_iter().map(signal).collect(), cx);
            // compare both paths after replay has reached the live boundary,
            // where the newest answer receives its default expansion.
            view.apply(
                vec![signal(
                    serde_json::from_value(
                        serde_json::json!({"type":"live", "time":"2026-10-18T21:41:58Z"}),
                    )
                    .unwrap(),
                )],
                cx,
            );
            view.folds.open.insert(0);
            view.relayout(false);
            assert_eq!(view.rows, streamed_rows);
            assert_eq!(lines(view), streamed_lines);
        });
    }
}

#[test]
fn a_toggle_lays_out_what_a_full_layout_does() {
    for name in ["multiturn", "shell", "tests", "plan", "facts"] {
        with_fixture(name, |view, cx| {
            let check = |view: &mut SessionView, what: &str| {
                let rows = view.rows.clone();
                view.relayout(false);
                assert!(view.rows == rows, "{name}: {what}");
            };
            for entry in view.turn_entries() {
                view.toggle_turn(entry, cx);
                check(view, "turn");
            }
            let rows: Vec<Row> = view.rows.iter().map(|(row, _)| *row).collect();
            for row in rows {
                match row {
                    Row::Item(entry, item) | Row::Nested(entry, item) => {
                        let key = Key::top(entry, item);
                        view.toggle(key, cx);
                        check(view, "call");
                        view.toggle_full(key, cx);
                        check(view, "full");
                    }
                    Row::Plan(entry, item) => {
                        view.toggle_plan(Key::top(entry, item), cx);
                        check(view, "plan");
                    }
                    _ => {}
                }
            }
        });
    }
}
