//! Active compaction belongs to the feed, not just the status bar.

use super::*;
use ev_client::{Endpoint, Signal};
use serde_json::{Value, json};

fn event(view: &mut SessionView, cx: &mut Context<SessionView>, mut value: Value) {
    // live, status, and text are ephemeral frames, not log entries.
    let ephemeral = matches!(value["type"].as_str(), Some("live" | "status" | "text"));
    if !ephemeral {
        value["seq"] = (view.transcript.state.last_seq + 1).into();
    }
    value["time"] = "2026-10-18T12:00:00Z".into();
    view.apply(
        vec![Followed::Signal(Signal::Event(Box::new(
            serde_json::from_value(value).unwrap(),
        )))],
        cx,
    );
}

fn with_session(check: impl FnOnce(&mut SessionView, &mut Context<SessionView>)) {
    let mut cx = gpui::TestAppContext::single();
    cx.new(|cx| {
        let (_tx, rx) = async_channel::unbounded();
        let client = Client::new(
            Endpoint::Socket("/nonexistent/ev-view-test.sock".into()),
            "test",
        );
        let mut view = SessionView::with_feed(
            "test".into(),
            "s".into(),
            client,
            crate::subagent::Clients::default(),
            rx,
            cx,
        );
        event(
            &mut view,
            cx,
            json!({"type":"session","session":{"id":"s","cwd":"/tmp"}}),
        );
        event(
            &mut view,
            cx,
            json!({"type":"turn.start","turn_start":{"id":"t"}}),
        );
        event(
            &mut view,
            cx,
            json!({"type":"message","message":{"role":"user","text":"Continue."}}),
        );
        view.apply(vec![Followed::Signal(Signal::Connected)], cx);
        event(&mut view, cx, json!({"type":"live","live":{}}));
        check(&mut view, cx);
        view
    });
}

fn status(view: &mut SessionView, cx: &mut Context<SessionView>, activity: &str) {
    event(
        view,
        cx,
        json!({"type":"status","status":{"activity":activity}}),
    );
}

fn indicators(view: &SessionView) -> Vec<usize> {
    view.rows
        .iter()
        .enumerate()
        .filter_map(|(ix, (row, _))| matches!(row, Row::Compacting(_)).then_some(ix))
        .collect()
}

fn assert_indicator(view: &SessionView) -> usize {
    let found = indicators(view);
    assert_eq!(found.len(), 1, "one active compaction row: {:?}", view.rows);
    found[0]
}

#[test]
fn live_and_status_compaction_add_exactly_one_row() {
    for live in [false, true] {
        with_session(|view, cx| {
            let before = view.rows.clone();
            let seq = view.transcript.state.last_seq;
            for _ in 0..3 {
                if live {
                    event(
                        view,
                        cx,
                        json!({"type":"live","live":{"status":{"activity":"compacting"}}}),
                    );
                } else {
                    status(view, cx, "compacting");
                }
                assert_eq!(view.rows.len(), before.len() + 1);
                assert_eq!(assert_indicator(view), before.len());
                assert_eq!(view.transcript.state.last_seq, seq);
            }
            status(view, cx, "responding");
            assert_eq!(indicators(view), [] as [usize; 0]);
            assert_eq!(view.rows, before);
        });
    }
}

#[test]
fn compaction_clears_on_turn_end_disconnect_end_and_reset() {
    for ending in ["done", "failed", "interrupted", "lost", "ended", "reset"] {
        with_session(|view, cx| {
            status(view, cx, "compacting");
            assert_indicator(view);
            match ending {
                "done" | "failed" | "interrupted" => event(
                    view,
                    cx,
                    json!({"type":"turn.end","turn_end":{"id":"t","status":ending}}),
                ),
                "lost" => view.apply(vec![Followed::Signal(Signal::Lost("offline".into()))], cx),
                "ended" => view.apply(vec![Followed::Ended(None)], cx),
                "reset" => view.apply(vec![Followed::Signal(Signal::Reset)], cx),
                _ => unreachable!(),
            }
            assert!(
                indicators(view).is_empty(),
                "stale indicator after {ending}"
            );
        });
    }
}

#[test]
fn reconnect_restores_compaction_from_live_without_another_status() {
    with_session(|view, cx| {
        status(view, cx, "compacting");
        assert_indicator(view);
        view.apply(vec![Followed::Signal(Signal::Lost("offline".into()))], cx);
        assert_eq!(indicators(view), [] as [usize; 0]);
        view.apply(vec![Followed::Signal(Signal::Connected)], cx);
        event(
            view,
            cx,
            json!({"type":"live","live":{"status":{"activity":"compacting"}}}),
        );
        assert_indicator(view);
    });
}

#[test]
fn folding_keeps_compaction_and_live_preserves_manual_fold() {
    with_session(|view, cx| {
        let entry = *view.turn_entries().last().unwrap();
        status(view, cx, "compacting");
        assert_indicator(view);
        view.toggle_turn(entry, cx);
        assert_indicator(view);
        status(view, cx, "compacting");
        event(
            view,
            cx,
            json!({"type":"live","live":{"status":{"activity":"compacting"}}}),
        );
        assert!(!view.folds.open.contains(&entry));
        assert_indicator(view);
        view.toggle_turn(entry, cx);
        assert_indicator(view);
    });
}

#[test]
fn completed_compaction_keeps_its_persisted_note() {
    with_session(|view, cx| {
        status(view, cx, "compacting");
        assert_indicator(view);
        event(
            view,
            cx,
            json!({"type":"compact","compact":{"summary":"Earlier context.","start":1,"before_tokens":12000,"after_tokens":2000}}),
        );
        status(view, cx, "responding");
        assert_eq!(indicators(view), [] as [usize; 0]);
        let note = view
            .rows
            .iter()
            .find_map(|(row, _)| match row {
                Row::Item(entry, item) => match &view.transcript.entries[*entry] {
                    ev_protocol::Entry::Turn(turn)
                        if matches!(
                            turn.items[*item],
                            ev_protocol::Item::Note(ev_protocol::Note::Compact { .. })
                        ) =>
                    {
                        Some(*row)
                    }
                    _ => None,
                },
                _ => None,
            })
            .expect("the persisted compaction note stays in the feed");
        event(
            view,
            cx,
            json!({"type":"turn.end","turn_end":{"id":"t","status":"done"}}),
        );
        assert!(view.rows.iter().any(|(row, _)| *row == note));
    });
}

#[test]
fn streaming_and_voice_updates_keep_compaction_between_stream_and_voice() {
    with_session(|view, cx| {
        status(view, cx, "compacting");
        assert_indicator(view);
        for (offset, delta) in [(0, "Working"), (7, " on context.")] {
            event(
                view,
                cx,
                json!({"type":"text","text":{"turn":"t","offset":offset,"delta":delta}}),
            );
            let indicator = assert_indicator(view);
            let stream = view
                .rows
                .iter()
                .position(|(row, _)| matches!(row, Row::Stream(..)))
                .unwrap();
            assert!(stream < indicator);
        }
        view.voice_lines.push(ev_client::VoiceLine {
            id: "v".into(),
            role: "assistant".into(),
            text: "Please wait".into(),
            ..Default::default()
        });
        for text in ["Please wait", "Please wait a moment"] {
            view.voice_lines[0].text = text.into();
            view.revoice();
            let indicator = assert_indicator(view);
            let voice = view
                .rows
                .iter()
                .position(|(row, _)| matches!(row, Row::Voice(..)))
                .unwrap();
            assert!(indicator < voice);
        }
        event(
            view,
            cx,
            json!({"type":"text","text":{"turn":"t","offset":19,"delta":" More."}}),
        );
        let indicator = assert_indicator(view);
        assert!(
            view.rows[..indicator]
                .iter()
                .any(|(row, _)| matches!(row, Row::Stream(..)))
        );
        assert!(matches!(view.rows[indicator + 1].0, Row::Voice(..)));
        view.voice_lines.clear();
        view.revoice();
        assert_eq!(assert_indicator(view), view.rows.len() - 1);
    });
}

#[test]
fn stale_activity_does_not_leak_into_a_new_turn_or_replay() {
    with_session(|view, cx| {
        status(view, cx, "compacting");
        assert_indicator(view);
        event(
            view,
            cx,
            json!({"type":"turn.end","turn_end":{"id":"t","status":"interrupted"}}),
        );
        event(
            view,
            cx,
            json!({"type":"turn.start","turn_start":{"id":"next"}}),
        );
        assert_eq!(indicators(view), [] as [usize; 0]);
        status(view, cx, "compacting");
        assert_indicator(view);
        view.apply(vec![Followed::Signal(Signal::Reset)], cx);
        event(
            view,
            cx,
            json!({"type":"session","session":{"id":"s","cwd":"/tmp"}}),
        );
        event(
            view,
            cx,
            json!({"type":"turn.start","turn_start":{"id":"replayed"}}),
        );
        assert!(indicators(view).is_empty(), "replay has no live activity");
        event(view, cx, json!({"type":"live","live":{}}));
        assert_eq!(indicators(view), [] as [usize; 0]);
    });
}

struct Feed(Entity<SessionView>);

impl Render for Feed {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.0.read(cx).transcript_list(&self.0, cx))
    }
}

#[gpui::test]
fn compaction_draws_in_the_reading_column_without_animation(cx: &mut gpui::TestAppContext) {
    let view = cx.new(|cx| {
        let (_tx, rx) = async_channel::unbounded();
        let mut view = SessionView::with_feed(
            "test".into(),
            "s".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        );
        let mut events = super::fixture::diff_session(0, 0);
        events.truncate(4);
        let mut batch: Vec<_> = events
            .into_iter()
            .map(|e| Followed::Signal(Signal::Event(Box::new(e))))
            .collect();
        batch.push(Followed::Signal(Signal::Connected));
        view.apply(batch, cx);
        event(
            &mut view,
            cx,
            json!({"type":"live","live":{"status":{"activity":"compacting"}}}),
        );
        view
    });
    let (_, cx) = cx.add_window_view(|_, _| Feed(view.clone()));
    let before = crate::perf::counters().animated;
    cx.update(|window, cx| window.draw(cx).clear());
    let bounds = cx
        .debug_bounds("compacting-context")
        .expect("compaction is in the visible feed");
    let column = cx.debug_bounds("transcript-column").unwrap();
    assert!(bounds.size.height > px(0.), "the note is visible");
    assert!(bounds.left() >= column.left() && bounds.right() <= column.right());
    assert_eq!(crate::perf::counters().animated, before);
    view.update(cx, |view, cx| status(view, cx, "responding"));
    assert!(view.read_with(cx, |view, _| indicators(view).is_empty()));
}

#[test]
fn compaction_preserves_the_readers_tail_follow_choice() {
    for follow in [false, true] {
        with_session(|view, cx| {
            view.at_tail.set(follow);
            let top = gpui::ListOffset {
                item_ix: 0,
                offset_in_item: px(5.),
            };
            view.list.scroll_to(top);
            for activity in ["compacting", "responding"] {
                status(view, cx, activity);
                let expected = if follow {
                    gpui::ListOffset {
                        item_ix: view.rows.len(),
                        offset_in_item: px(0.),
                    }
                } else {
                    top
                };
                let actual = view.list.logical_scroll_top();
                assert_eq!(actual.item_ix, expected.item_ix);
                assert_eq!(actual.offset_in_item, expected.offset_in_item);
                assert_eq!(view.at_tail.get(), follow);
            }
        });
    }
}

#[test]
fn a_batched_turn_boundary_keeps_only_the_new_turns_activity() {
    with_session(|view, cx| {
        status(view, cx, "compacting");
        let seq = view.transcript.state.last_seq;
        let batch = [
            json!({"type":"turn.end","seq":seq+1,"turn_end":{"id":"t","status":"done"}}),
            json!({"type":"turn.start","seq":seq+2,"turn_start":{"id":"next"}}),
            json!({"type":"status","status":{"activity":"compacting"}}),
        ]
        .into_iter()
        .map(|mut value| {
            value["time"] = "2026-10-18T12:00:00Z".into();
            Followed::Signal(Signal::Event(Box::new(
                serde_json::from_value(value).unwrap(),
            )))
        })
        .collect();
        view.apply(batch, cx);
        let row = assert_indicator(view);
        assert_eq!(
            view.rows[row].0,
            Row::Compacting(view.transcript.entries.len() - 1)
        );
    });
}

#[test]
fn structured_progress_is_authoritative_and_clears_on_disconnect() {
    with_session(|view, cx| {
        let progress = json!({"turn":"t","started":"2026-10-18T12:00:00Z","attempt":2,"phase":"retrying","error":"provider unavailable"});
        event(
            view,
            cx,
            json!({"type":"status","status":{"activity":"compacting","compaction":progress}}),
        );
        assert_eq!(view.compaction.as_ref().unwrap().attempt, 2);
        let shape = view.rows[assert_indicator(view)].1;
        view.apply(vec![Followed::Signal(Signal::Lost("offline".into()))], cx);
        assert!(view.compaction.is_none());
        assert!(view.compaction_clock.is_none());
        view.apply(vec![Followed::Signal(Signal::Connected)], cx);
        event(
            view,
            cx,
            json!({"type":"live","live":{"status":{"activity":"compacting","compaction":progress}}}),
        );
        assert_eq!(view.rows[assert_indicator(view)].1, shape);
        status(view, cx, "responding");
        assert!(view.compaction.is_none());
        assert!(view.compaction_clock.is_none());
    });
}

fn pause(view: &mut SessionView, cx: &mut Context<SessionView>) {
    event(
        view,
        cx,
        json!({"type":"turn.end","turn_end":{"id":"t","status":"failed","reason":"compaction","error":"The provider could not summarize earlier messages."}}),
    );
}

#[test]
fn resume_is_stable_deduplicated_and_preserves_the_draft() {
    with_session(|view, cx| {
        pause(view, cx);
        view.set_box("Keep this draft", cx);
        let attachment = ev_protocol::Attachment {
            name: "draft.png".into(),
            ..Default::default()
        };
        view.restore_attachments(std::slice::from_ref(&attachment));
        assert!(view.can_resume_compaction("t"));
        view.resume_compaction(cx);
        assert_eq!(view.sending.len(), 1);
        let input = &view.sending[0];
        assert_eq!(input.id, "t");
        assert_eq!(input.resume.as_deref(), Some("t"));
        assert_eq!(input.mode, ev_protocol::STEER);
        assert_eq!(input.text, "Continue from where you stopped.");
        assert_eq!(view.editor.read(cx).text(), "Keep this draft");
        assert_eq!(view.attaching.ready().unwrap(), vec![attachment]);
        view.resume_compaction(cx);
        assert_eq!(view.sending.len(), 1);
    });
}

#[test]
fn resume_respects_connection_and_new_human_input() {
    with_session(|view, cx| {
        pause(view, cx);
        // another client's control is taken by the click, as Stop does.
        view.steering.set_controller("other-client".into());
        assert!(view.takes().is_some());
        assert!(view.can_resume_compaction("t"));
        view.steering.set_controller(String::new());
        view.apply(vec![Followed::Signal(Signal::Lost("offline".into()))], cx);
        view.resume_compaction(cx);
        assert_eq!(view.sending, [] as [Input; 0]);
        view.apply(vec![Followed::Signal(Signal::Connected)], cx);
        event(
            view,
            cx,
            json!({"type":"input","input":{"id":"new","text":"New direction","mode":"steer"}}),
        );
        assert!(view.transcript.state.compaction_paused.is_none());
        view.resume_compaction(cx);
        assert_eq!(view.sending, [] as [Input; 0]);
    });
}

#[test]
fn folded_compaction_failure_keeps_wrapped_recovery_row() {
    with_session(|view, cx| {
        pause(view, cx);
        let entry = *view.turn_entries().last().unwrap();
        view.toggle_turn(entry, cx);
        assert!(view.rows.iter().any(|(row, _)| *row == Row::TurnEnd(entry)));
    });
}

#[gpui::test]
fn recovery_error_wraps_in_a_narrow_column(cx: &mut gpui::TestAppContext) {
    let view = cx.new(|cx| {
        let (_tx, rx) = async_channel::unbounded();
        let mut view = SessionView::with_feed("test".into(), "s".into(), crate::bench_client(), crate::subagent::Clients::default(), rx, cx);
        event(&mut view, cx, json!({"type":"session","session":{"id":"s","cwd":"/tmp"}}));
        event(&mut view, cx, json!({"type":"turn.start","turn_start":{"id":"t"}}));
        view.apply(vec![Followed::Signal(Signal::Connected)], cx);
        event(&mut view, cx, json!({"type":"live","live":{}}));
        event(&mut view, cx, json!({"type":"turn.end","turn_end":{"id":"t","status":"failed","reason":"compaction","error":"The summary request timed out while waiting for the provider. Your earlier messages and tool results remain intact. Check your connection and try again when the service is available."}}));
        view
    });
    let (_, cx) = cx.add_window_view(|_, _| Feed(view.clone()));
    cx.simulate_resize(gpui::size(px(380.), px(700.)));
    cx.update(|window, cx| window.draw(cx).clear());
    let error = cx
        .debug_bounds("compaction-error")
        .expect("readable failure detail");
    assert!(
        error.size.height > px(30.),
        "the error must wrap instead of truncating: {error:?}"
    );
    let column = cx.debug_bounds("transcript-column").unwrap();
    assert!(error.right() <= column.right());
    assert!(cx.debug_bounds("compaction-resume").is_some());
}

#[test]
fn failed_recovery_leaves_draft_and_attachments_untouched() {
    let mut cx = gpui::TestAppContext::single();
    let attachment = ev_protocol::Attachment {
        name: "draft.png".into(),
        ..Default::default()
    };
    let view = cx.new(|cx| {
        let (_tx, rx) = async_channel::unbounded();
        let client = Client::new(
            Endpoint::Socket("/nonexistent/ev-view-test.sock".into()),
            "test",
        );
        let mut view = SessionView::with_feed(
            "test".into(),
            "s".into(),
            client,
            crate::subagent::Clients::default(),
            rx,
            cx,
        );
        event(
            &mut view,
            cx,
            json!({"type":"session","session":{"id":"s","cwd":"/tmp"}}),
        );
        event(
            &mut view,
            cx,
            json!({"type":"turn.start","turn_start":{"id":"t"}}),
        );
        view.apply(vec![Followed::Signal(Signal::Connected)], cx);
        event(&mut view, cx, json!({"type":"live","live":{}}));
        pause(&mut view, cx);
        view.set_box("Unsent draft", cx);
        view.restore_attachments(std::slice::from_ref(&attachment));
        view.resume_compaction(cx);
        view
    });
    cx.run_until_parked();
    view.update(&mut cx, |view, cx| {
        assert_eq!(view.sending, [] as [Input; 0]);
        assert_eq!(view.editor.read(cx).text(), "Unsent draft");
        assert_eq!(view.attaching.ready().unwrap(), vec![attachment]);
        assert!(
            view.notice
                .as_deref()
                .unwrap()
                .starts_with("Could not resume compaction:")
        );
        assert!(view.can_resume_compaction("t"));
        assert!(view.unsent.is_none());
    });
}
