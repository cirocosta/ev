use super::*;
use crate::feed::Followed;
use ev_client::Signal;
use ev_gui::{TestAppContext, VisualTestContext, px};

fn events() -> Vec<ev_protocol::Event> {
    include_str!("../../../../ev-protocol/tests/fixtures/continuous-shell.jsonl")
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn location(t: &Transcript, id: &str) -> (usize, usize) {
    t.entries
        .iter()
        .enumerate()
        .find_map(|(entry, e)| {
            let Entry::Turn(turn) = e else { return None };
            turn.items
                .iter()
                .position(|item| matches!(item, Item::Tool(tool) if tool.call.id == id))
                .map(|item| (entry, item))
        })
        .unwrap()
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
}

#[test]
fn recorded_process_rows_hide_empty_polls_but_keep_narration_tests_and_errors() {
    let transcript = Transcript::from_events(&events());
    let mut folds = Folds::default();
    folds.open.extend([0, 1]);
    let rows = super::super::rows::rows_with(
        &transcript,
        &folds,
        &HashMap::new(),
        &super::super::rows::ToolCache::default(),
        0,
    );
    let origin = location(&transcript, "build");
    let process = transcript.shells.process(origin).unwrap();
    assert!(rows.contains(&Row::Item(origin.0, origin.1)));
    for id in ["empty", "partial", "continue", "many"] {
        let at = location(&transcript, id);
        assert!(!rows.contains(&Row::Item(at.0, at.1)), "consumed {id}");
    }
    for id in ["parallel", "failure", "unknown"] {
        let at = location(&transcript, id);
        assert!(
            rows.contains(&Row::Item(at.0, at.1)),
            "visible metadata/error {id}"
        );
    }
    assert!(rows.iter().any(|row| matches!(row, Row::Test(_))));
    assert!(copy_text(&transcript, process).contains("test synthetic::append ... ok\n"));
    assert_eq!(
        copy_text(&transcript, process).matches("Compiling").count(),
        1
    );
    assert!(!copy_text(&transcript, process).contains("Independent synthetic process"));
    assert_eq!(rows.iter().filter(|row| matches!(row, Row::Item(e, i) if matches!(&transcript.entries[*e], Entry::Turn(turn) if matches!(turn.items[*i], Item::Assistant { .. })))).count(), 3);
}

#[ev_gui::test]
fn child_reset_evicts_only_that_childs_terminal_resources(cx: &mut TestAppContext) {
    let (_tx, rx) = async_channel::unbounded();
    let view = cx.new(|cx| {
        SessionView::with_feed(
            "synthetic".into(),
            "parent".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    let handle = view.clone();
    view.update(cx, |view, cx| {
        let _wake = view.stage_inline_child(cx);
        let call = *view.children.keys().next().unwrap();
        let transcript = Transcript::from_events(&events());
        let origin = location(&transcript, "build");
        view.children.get_mut(&call).unwrap().transcript = transcript;
        let _card = view
            .terminal_card(Key::child(call, origin.0, origin.1), &handle, cx)
            .unwrap();
        assert_eq!(view.terminal_surfaces.views.borrow().len(), 1);
        view.terminal_surfaces
            .sizes
            .borrow_mut()
            .insert(Key::child(call, origin.0, origin.1), 3);
        view.terminal_shape(Row::Child(call, Step::Item(origin.0, origin.1)));
        assert_eq!(view.terminal_surfaces.shapes.borrow().len(), 1);
        view.child_changed(call, vec![Followed::Signal(Signal::Reset)], cx);
        assert!(view.terminal_surfaces.shapes.borrow().is_empty());
        assert!(view.terminal_surfaces.views.borrow().is_empty());
        assert!(view.terminal_surfaces.sizes.borrow().is_empty());
        for count in [6, 10, events().len()] {
            view.children.get_mut(&call).unwrap().transcript =
                Transcript::from_events(&events()[..count]);
            let _card = view
                .terminal_card(Key::child(call, origin.0, origin.1), &handle, cx)
                .unwrap();
        }
        assert_eq!(view.terminal_surfaces.views.borrow().len(), 1);
        view.terminal_surfaces.retain(|key| key.call.is_none());
        assert!(view.terminal_surfaces.views.borrow().is_empty());
    });
}

#[ev_gui::test]
fn later_turn_updates_the_cached_origin_and_originals_and_search_reveal_exact_calls(
    cx: &mut TestAppContext,
) {
    let (_tx, rx) = async_channel::unbounded();
    let (view, cx) = cx.add_window_view(|_, cx| {
        SessionView::with_feed(
            "synthetic".into(),
            "synthetic-terminal".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    cx.simulate_resize(ev_gui::size(px(1100.), px(1000.)));
    let all = events();
    let boundary = all
        .iter()
        .position(|e| e.kind == ev_protocol::TYPE_TURN_END)
        .unwrap()
        + 1;
    view.update(cx, |view, cx| {
        view.replayed = true;
        view.connection = super::super::Connection::Live;
        view.apply(
            all[..boundary]
                .iter()
                .cloned()
                .map(|e| Followed::Signal(Signal::Event(Box::new(e))))
                .collect(),
            cx,
        );
    });
    draw(cx);
    let (origin, before) = view.read_with(cx, |view, _| {
        let origin = location(&view.transcript, "build");
        let before = view
            .rows
            .iter()
            .find(|(row, _)| *row == Row::Item(origin.0, origin.1))
            .unwrap()
            .1;
        (origin, before)
    });
    view.update(cx, |view, cx| {
        view.at_tail.set(false);
        view.apply(
            all[boundary..]
                .iter()
                .cloned()
                .map(|e| Followed::Signal(Signal::Event(Box::new(e))))
                .collect(),
            cx,
        );
        let after = view
            .rows
            .iter()
            .find(|(row, _)| *row == Row::Item(origin.0, origin.1))
            .unwrap()
            .1;
        assert_ne!(
            before, after,
            "later-turn polls remeasure the earlier origin"
        );
        assert_eq!(
            view.terminal_surfaces.views.borrow().len(),
            1,
            "existing surface retained before drawing independent command"
        );
        view.show_shell_observations(Key::top(origin.0, origin.1), cx);
        let empty = location(&view.transcript, "empty");
        assert!(
            view.rows
                .iter()
                .any(|(row, _)| *row == Row::Nested(empty.0, empty.1))
        );
        view.folds.shells.clear();
        view.relayout(false);
        let poll = location(&view.transcript, "continue");
        view.jump(poll, cx);
        assert!(view.folds.shells.contains(&Key::top(origin.0, origin.1)));
        assert!(
            view.rows
                .iter()
                .any(|(row, _)| *row == Row::Nested(poll.0, poll.1))
        );
        view.folds.shells.clear();
        view.relayout(false);
    });
    draw(cx);
    assert_search_exposes_originals(&view, cx);
}

fn assert_search_exposes_originals(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| view.update(cx, |view, cx| view.start_feed_search(window, cx)));
    view.read_with(cx, |view, _| {
        let poll = location(&view.transcript, "empty");
        assert!(
            view.rows
                .iter()
                .any(|(row, _)| *row == Row::Nested(poll.0, poll.1))
        );
    });
    view.update(cx, SessionView::leave_feed_search);
    view.read_with(cx, |view, _| {
        let poll = location(&view.transcript, "empty");
        assert!(
            !view
                .rows
                .iter()
                .any(|(row, _)| *row == Row::Nested(poll.0, poll.1))
        );
    });
}

#[ev_gui::test]
fn cross_turn_poll_retains_history_shapes_and_reader_offset(cx: &mut TestAppContext) {
    let (_tx, rx) = async_channel::unbounded();
    let view = cx.new(|cx| {
        SessionView::with_feed(
            "synthetic".into(),
            "history".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    view.update(cx, |view, cx| {
        let all = events();
        let mut history = all[..12].to_vec();
        // many unrelated intervening turns must not be regenerated by a poll.
        for i in 0..100 {
            for mut value in [
                serde_json::json!({"type":"turn.start","turn_start":{"id":format!("middle-{i}")}}),
                serde_json::json!({"type":"message","message":{"role":"assistant","text":format!("retained prose {i}")}}),
                serde_json::json!({"type":"turn.end","turn_end":{"id":format!("middle-{i}"),"status":"done"}}),
            ] {
                value["time"] = serde_json::json!("2026-10-20T12:00:00Z");
                value["seq"] = serde_json::json!(history.len() + 1);
                history.push(serde_json::from_value(value).unwrap());
            }
        }
        for event in &all[12..15] {
            let mut event = event.clone();
            event.seq = history.len() as u64 + 1;
            history.push(event);
        }
        let mut result = all[15].clone();
        result.seq = history.len() as u64 + 1;
        let next = result.seq + 1;
        view.replayed = true;
        view.connection = super::super::Connection::Live;
        let batch = |events: Vec<ev_protocol::Event>| events.into_iter()
            .map(|e| Followed::Signal(Signal::Event(Box::new(e)))).collect();
        view.apply(batch(history), cx);
        let origin = location(&view.transcript, "build");
        let origin_row = Row::Item(origin.0, origin.1);
        let activity_row = Row::Activity(origin.0, origin.1);
        assert!(!view.rows.iter().any(|(row, _)| *row == activity_row));
        let origin_ix = view.rows.iter().position(|(row, _)| *row == origin_row).unwrap();
        let from = view.transcript.entries.len() - 1;
        // poison retained shapes: rebuilding even unchanged prose would erase this.
        for (_, shape) in &mut view.rows { *shape ^= 0xdead_beef; }
        let before = view.rows.clone();
        view.at_tail.set(false);
        let top = ev_gui::ListOffset { item_ix: origin_ix, offset_in_item: px(17.) };
        view.list.scroll_to(top);
        view.apply(batch(vec![result]), cx);
        let after = view.list.logical_scroll_top();
        assert_eq!(after.item_ix, top.item_ix);
        assert_eq!(after.offset_in_item, top.offset_in_item);
        for (ix, (row, shape)) in before.iter().enumerate() {
            if super::super::rows::row_entry(*row) >= from { continue; }
            // the section summary depends on the process as well as its terminal.
            if ix == origin_ix || *row == activity_row { assert_ne!(view.rows[ix].1, *shape); }
            else { assert_eq!(view.rows[ix], (*row, *shape), "retained {row:?}"); }
        }
        assert_eq!(view.terminal_surfaces.shapes.borrow().len(), 1);
        view.show_shell_observations(Key::top(origin.0, origin.1), cx);
        let before = view.rows.clone();
        let later = all[18..20].iter().enumerate().map(|(i, event)| {
            let mut event = event.clone();
            event.seq = next + i as u64;
            event
        }).collect();
        view.apply(batch(later), cx);
        for (ix, row) in before.iter().enumerate() {
            if super::super::rows::row_entry(row.0) < from { assert_eq!(view.rows[ix], *row); }
        }
        view.terminal_surfaces.clear();
        assert!(view.terminal_surfaces.shapes.borrow().is_empty());
    });
}

#[test]
fn consolidated_timing_is_not_an_initial_background_observation_duration() {
    let mut process = ShellProcess {
        origin: (0, 0),
        id: "p".into(),
        observations: Vec::new(),
        revision: 0,
    };
    let result = ev_protocol::ToolResult {
        seq: 0,
        time: "2026-10-20T12:00:00Z".parse().unwrap(),
        text: String::new(),
        failed: false,
        interrupted: false,
        skipped: false,
        facts: None,
        attachments: None,
        run: Some(ev_protocol::Run {
            start: "2026-10-20T12:00:00Z".parse().unwrap(),
            duration_ms: 10,
        }),
    };
    assert_eq!(
        process_timing(&process, Some(&result)).as_deref(),
        Some("10ms")
    );
    process.observations.push(ev_protocol::ShellObservation {
        at: (0, 0),
        seq: 0,
        output: Some(String::new().into()),
        running: Some(true),
        exit_code: None,
        truncated: false,
    });
    process.observations.push(ev_protocol::ShellObservation {
        at: (0, 1),
        seq: 1,
        output: Some(String::new().into()),
        running: Some(false),
        exit_code: Some(0),
        truncated: false,
    });
    assert_eq!(process_timing(&process, Some(&result)), None);
    assert_eq!(
        crate::tools::timing::completed(Some(&result)).as_deref(),
        Some("10ms"),
        "exact per-call timing stays available"
    );
}
