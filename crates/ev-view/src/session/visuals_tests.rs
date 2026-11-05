use super::*;
use crate::cards;
use ev_gui::{Modifiers, TestAppContext, VisualTestContext, point};
use serde_json::json;

fn session<'a>(
    cx: &'a mut TestAppContext,
    text: &str,
) -> (Entity<SessionView>, &'a mut VisualTestContext) {
    let (view, cx) =
        cx.add_window_view(|_, cx| crate::session::closed_view("machine", "diagram", cx));
    view.update(cx, |view, cx| {
        let events = [
            json!({"type":"session","session":{"id":"diagram","cwd":"/w"}}),
            json!({"type":"turn.start","turn_start":{"id":"t"}}),
            json!({"type":"message","message":{"role":"assistant","text":text}}),
            json!({"type":"turn.end","turn_end":{"id":"t","status":"done"}}),
            json!({"type":"live","live":{}}),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, mut value)| {
            value["seq"] = (index + 1).into();
            value["time"] = "2026-10-24T12:00:00Z".into();
            Followed::Signal(ev_client::Signal::Event(Box::new(
                serde_json::from_value(value).unwrap(),
            )))
        })
        .collect();
        view.apply(events, cx);
        view.editor
            .update(cx, |editor, cx| editor.set_text("unsent draft", cx));
    });
    cx.simulate_resize(ev_gui::size(px(1000.), px(700.)));
    cx.update(|window, cx| view.read(cx).focus_box(window, cx));
    cx.redraw();
    cx.run_until_parked();
    cx.redraw();
    (view, cx)
}

/// Draws once diagrams laid out on workers have landed.
fn draw_laid_out(cx: &mut VisualTestContext) {
    cx.redraw();
    cx.run_until_parked();
    cx.redraw();
}

fn feed_event(
    view: &Entity<SessionView>,
    cx: &mut VisualTestContext,
    mut value: serde_json::Value,
) {
    view.update(cx, |view, cx| {
        if value["type"] != "text" {
            value["seq"] = (view.transcript.state.last_seq + 1).into();
        }
        value["time"] = "2026-10-25T15:00:00Z".into();
        view.apply(
            vec![Followed::Signal(ev_client::Signal::Event(Box::new(
                serde_json::from_value(value).unwrap(),
            )))],
            cx,
        );
    });
}

fn feed_wheel(cx: &mut VisualTestContext, delta: f32) {
    let position = point(px(500.), px(250.));
    cx.simulate_mouse_move(position, None, Modifiers::default());
    cx.simulate_event(ev_gui::ScrollWheelEvent {
        position,
        delta: ev_gui::ScrollDelta::Pixels(point(px(0.), px(delta))),
        ..Default::default()
    });
    cx.run_until_parked();
    cx.redraw();
    cx.redraw();
}

#[ev_gui::test]
fn composer_caret_scroll_uses_its_parent_without_moving_the_conversation(cx: &mut TestAppContext) {
    cx.update(crate::shortcuts::tests::install_owner);
    let (view, cx) = session(cx, &"Earlier conversation line\n".repeat(200));
    feed_wheel(cx, 180.);
    let before = view.read_with(cx, |view, _| {
        assert!(!view.at_tail.get());
        let at = view.list.logical_scroll_top();
        (at.item_ix, at.offset_in_item)
    });
    let editor = view.read_with(cx, |view, _| view.editor.clone());
    let scroll = editor.read_with(cx, |editor, _| editor.composer_scroll_handle().unwrap());
    let text = (1..=30)
        .map(|n| format!("Disposable QA row {n:02}"))
        .collect::<Vec<_>>()
        .join("\n");
    cx.update(|window, cx| {
        view.read(cx).focus_box(window, cx);
        cx.write_to_clipboard(ev_gui::ClipboardItem::new_string(text.clone()));
    });
    cx.simulate_keystrokes("cmd-a cmd-v");
    for keys in ["", "cmd-up", "down", "cmd-down"] {
        if !keys.is_empty() {
            cx.simulate_keystrokes(keys);
        }
        cx.run_until_parked();
        cx.redraw();
        let viewport = cx.debug_bounds("composer-text").unwrap();
        assert_eq!(
            scroll.bounds(),
            viewport,
            "the handle belongs to the production capped parent"
        );
        assert!(scroll.max_offset().height > px(0.));
        if matches!(keys, "cmd-up" | "down") {
            assert_eq!(scroll.offset().y, px(0.));
        } else {
            assert!((scroll.offset().y + scroll.max_offset().height).abs() < px(0.01));
        }
        view.read_with(cx, |view, cx| {
            assert_eq!(view.box_text(cx), text);
            assert!(!view.at_tail.get());
            let after = view.list.logical_scroll_top();
            assert_eq!((after.item_ix, after.offset_in_item), before);
        });
    }
}

#[ev_gui::test]
fn thinking_disclosure_preserves_choice_growth_and_reading_position(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "Earlier answer.");
    feed_event(
        &view,
        cx,
        json!({"type":"turn.start","turn_start":{"id":"thinking-turn"}}),
    );
    feed_event(
        &view,
        cx,
        json!({"type":"thinking","thinking":{"op":"delta","turn":"thinking-turn","segment":"stable","delta":" \n"}}),
    );
    cx.redraw();
    assert!(cx.debug_bounds("thinking-toggle").is_none());
    feed_event(
        &view,
        cx,
        json!({"type":"thinking","thinking":{"op":"delta","turn":"thinking-turn","segment":"stable","delta":"Readable, plain **not markdown**."}}),
    );
    cx.redraw();
    assert!(cx.debug_bounds("thinking-toggle").is_some());
    assert!(cx.debug_bounds("thinking-text").is_none());
    let toggle = cx.debug_bounds("thinking-toggle").unwrap();
    cx.simulate_click(toggle.center(), Modifiers::default());
    cx.redraw();
    let height = cx.debug_bounds("thinking-text").unwrap().size.height;
    let before = view.read_with(cx, |view, _| view.list.logical_scroll_top());
    feed_event(
        &view,
        cx,
        json!({"type":"thinking","thinking":{"op":"delta","turn":"thinking-turn","segment":"stable","delta":"\nAnother line.\n".repeat(8)}}),
    );
    cx.redraw();
    assert!(cx.debug_bounds("thinking-text").unwrap().size.height > height);
    view.read_with(cx, |view, _| {
        assert!(view.folds.calls.contains(&Key::top(1, 0)));
        let after = view.list.logical_scroll_top();
        assert_eq!(
            (before.item_ix, before.offset_in_item),
            (after.item_ix, after.offset_in_item)
        );
        assert!(!view.at_tail.get());
    });
    let toggle = cx.debug_bounds("thinking-toggle").unwrap().center();
    cx.simulate_click(toggle, Modifiers::default());
    cx.redraw();
    assert!(cx.debug_bounds("thinking-text").is_none());
    feed_event(
        &view,
        cx,
        json!({"type":"thinking","thinking":{"op":"end","turn":"thinking-turn","segment":"stable","duration_ms":1500,"truncated":true,"interrupted":false}}),
    );
    cx.redraw();
    assert!(cx.debug_bounds("thinking-text").is_none());
    view.read_with(cx, |view, _| {
        assert!(!view.folds.calls.contains(&Key::top(1, 0)));
    });
}

#[ev_gui::test]
fn latest_answer_is_expanded_without_disclosure_controls(cx: &mut TestAppContext) {
    let text = "A paragraph in the latest answer.\n\n".repeat(40);
    let (view, cx) = session(cx, &text);
    assert!(cx.debug_bounds("answer-clip").unwrap().size.height > px(cards::disclosure::CAP));
    assert!(cx.debug_bounds("answer-more").is_none());
    view.update(cx, |view, cx| view.toggle_full(Key::top(0, 0), cx));
    cx.redraw();
    view.read_with(cx, |view, _| assert!(view.folds.text_full(Key::top(0, 0))));
    assert!(cx.debug_bounds("answer-more").is_none());
    feed_event(
        &view,
        cx,
        json!({"type":"turn.start","turn_start":{"id":"next"}}),
    );
    feed_event(
        &view,
        cx,
        json!({"type":"message","message":{"role":"assistant","text":"Next answer"}}),
    );
    view.update(cx, |view, cx| view.toggle_full(Key::top(0, 0), cx));
    view.read_with(cx, |view, _| {
        assert!(
            !view.folds.text_full(Key::top(0, 0)),
            "older answers still fold"
        );
        assert!(view.folds.text_full(Key::top(1, 0)));
    });
}

#[ev_gui::test]
fn paused_stream_keeps_visible_content_through_append_and_finalization(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "Earlier answer.");
    feed_event(
        &view,
        cx,
        json!({"type":"turn.start","turn_start":{"id":"stream"}}),
    );
    let mut text = "Earlier paragraph.\n\n".repeat(30);
    text.push_str("| Reading anchor | Value |\n|---|---|\n| Keep this table still | 42 |\n\n");
    text.push_str(&"A paragraph below the reading anchor.\n\n".repeat(4));
    // isolate scroll anchoring from the separate default-expansion regression.
    view.update(cx, |view, _| {
        view.folds
            .full
            .insert(super::rows::stream_key(&view.transcript).unwrap());
    });
    feed_event(
        &view,
        cx,
        json!({"type":"text","text":{"turn":"stream","offset":0,"delta":text}}),
    );
    for _ in 0..4 {
        cx.redraw();
    }
    view.update(cx, |view, cx| {
        view.jump_to_latest();
        view.panes.redraw_transcript(cx);
    });
    cx.redraw();
    feed_wheel(cx, 25.);
    let anchor = cx
        .debug_bounds("table-viewport")
        .expect("visible reading anchor");
    view.read_with(cx, |view, _| {
        assert!(!view.at_tail.get());
        assert!(anchor.top() < view.list.viewport_bounds().bottom());
        assert!(anchor.bottom() > view.list.viewport_bounds().top());
    });
    let check = |cx: &mut VisualTestContext, stage: &str| {
        for _ in 0..3 {
            cx.redraw();
        }
        let after = cx
            .debug_bounds("table-viewport")
            .expect("reading anchor remains rendered");
        assert!(
            (after.top() - anchor.top()).abs() <= px(1.),
            "{stage}: reading anchor moved: {anchor:?} -> {after:?}"
        );
        view.read_with(cx, |view, _| assert!(!view.at_tail.get()));
    };
    for _ in 0..8 {
        let delta = "More text arrives below the reading position. ";
        let offset = text.len();
        text.push_str(delta);
        feed_event(
            &view,
            cx,
            json!({"type":"text","text":{"turn":"stream","offset":offset,"delta":delta}}),
        );
        check(cx, "append");
    }
    feed_event(
        &view,
        cx,
        json!({"type":"message","message":{"role":"assistant","text":text}}),
    );
    check(cx, "finalize");
    view.read_with(cx, |view, _| assert!(view.stream_anchor.get().is_none()));
    feed_event(
        &view,
        cx,
        json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"after-finalize","name":"shell","arguments":{"command":"echo hello"}}]}}),
    );
    check(cx, "new tool after finalize");
    feed_event(
        &view,
        cx,
        json!({"type":"turn.end","turn_end":{"id":"stream","status":"done"}}),
    );
    check(cx, "turn end");
}

#[ev_gui::test]
fn reading_anchor_corrects_small_and_fractional_displacements(cx: &mut TestAppContext) {
    let mut text = "Earlier paragraph.\n\n".repeat(30);
    text.push_str("| Reading anchor | Value |\n|---|---|\n| Keep this table still | 42 |\n\n");
    text.push_str(&"A paragraph below the reading anchor.\n\n".repeat(4));
    let (view, cx) = session(cx, "Earlier answer.");
    feed_event(
        &view,
        cx,
        json!({"type":"turn.start","turn_start":{"id":"stream"}}),
    );
    feed_event(
        &view,
        cx,
        json!({"type":"text","text":{"turn":"stream","offset":0,"delta":text}}),
    );
    for _ in 0..4 {
        cx.redraw();
    }
    view.update(cx, |view, cx| {
        view.jump_to_latest();
        view.panes.redraw_transcript(cx);
    });
    cx.redraw();
    feed_wheel(cx, 25.);
    feed_event(
        &view,
        cx,
        json!({"type":"message","message":{"role":"assistant","text":text}}),
    );
    for _ in 0..4 {
        cx.redraw();
    }
    for displacement in [8., -8., 0.75, -0.75, 25., -25.] {
        let before = cx.debug_bounds("table-viewport").unwrap();
        let wanted = before.top() - px(displacement);
        view.update(cx, |view, _| {
            assert!(!view.at_tail.get());
            view.stream_anchor.set(Some(super::reading::Anchor {
                key: Key::top(1, 0),
                block: 30,
                top: wanted,
                viewport: view.list.viewport_bounds(),
            }));
        });
        for _ in 0..4 {
            cx.redraw();
        }
        let after = cx.debug_bounds("table-viewport").unwrap();
        assert!(
            (after.top() - wanted).abs() <= px(0.5),
            "{displacement}px correction: {before:?} -> {after:?}, wanted {wanted:?}"
        );
        view.read_with(cx, |view, _| assert!(view.stream_anchor.get().is_none()));
    }
}

#[ev_gui::test]
fn stream_preserves_head_through_finalization(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "Earlier answer.");
    feed_event(
        &view,
        cx,
        json!({"type":"turn.start","turn_start":{"id":"stream"}}),
    );
    view.update(cx, |view, _| {
        view.folds
            .full
            .insert(super::rows::stream_key(&view.transcript).unwrap());
    });
    let before = view.read_with(cx, |view, _| view.list.logical_scroll_top());
    let mut text = String::new();
    let check = |cx: &mut VisualTestContext| {
        for _ in 0..3 {
            cx.redraw();
        }
        view.read_with(cx, |view, _| {
            assert!(!view.at_tail.get());
            let after = view.list.logical_scroll_top();
            assert_eq!(
                (after.item_ix, after.offset_in_item),
                (before.item_ix, before.offset_in_item)
            );
        });
    };
    for _ in 0..5 {
        let delta = "New paragraph in a streaming answer.\n\n".repeat(12);
        let offset = text.len();
        text.push_str(&delta);
        feed_event(
            &view,
            cx,
            json!({"type":"text","text":{"turn":"stream","offset":offset,"delta":delta}}),
        );
        check(cx);
    }
    feed_event(
        &view,
        cx,
        json!({"type":"message","message":{"role":"assistant","text":text}}),
    );
    check(cx);
    feed_event(
        &view,
        cx,
        json!({"type":"turn.end","turn_end":{"id":"stream","status":"done"}}),
    );
    check(cx);
}

#[ev_gui::test]
fn replay_only_opens_latest_and_live_answers_remain_open(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "Initial answer.");
    view.update(cx, |view, cx| {
        view.apply(vec![Followed::Signal(ev_client::Signal::Reset)], cx);
    });
    for value in [
        json!({"type":"session","session":{"id":"replay","cwd":"/w"}}),
        json!({"type":"turn.start","turn_start":{"id":"replay"}}),
        json!({"type":"message","message":{"role":"assistant","text":"Old answer"}}),
        json!({"type":"message","message":{"role":"assistant","text":"Newest answer"}}),
        json!({"type":"turn.end","turn_end":{"id":"replay","status":"done"}}),
        json!({"type":"live","live":{}}),
    ] {
        feed_event(&view, cx, value);
    }
    view.read_with(cx, |view, _| {
        assert!(!view.folds.text_full(Key::top(0, 0)));
        assert!(view.folds.text_full(Key::top(0, 1)));
    });
    feed_event(
        &view,
        cx,
        json!({"type":"turn.start","turn_start":{"id":"next"}}),
    );
    feed_event(
        &view,
        cx,
        json!({"type":"message","message":{"role":"assistant","text":"First live answer"}}),
    );
    feed_event(
        &view,
        cx,
        json!({"type":"message","message":{"role":"assistant","text":"Second live answer"}}),
    );
    view.read_with(cx, |view, _| {
        assert!(view.folds.text_full(Key::top(0, 1)));
        assert!(view.folds.text_full(Key::top(1, 0)));
        assert!(view.folds.text_full(Key::top(1, 1)));
    });
}

#[ev_gui::test]
fn latest_stream_stays_expanded_through_finalization_and_local_restore(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "Initial answer.");
    feed_event(
        &view,
        cx,
        json!({"type":"turn.start","turn_start":{"id":"next"}}),
    );
    let mut text = "A streamed paragraph.\n\n".repeat(40);
    feed_event(
        &view,
        cx,
        json!({"type":"text","text":{"turn":"next","offset":0,"delta":text}}),
    );
    let key = Key::top(1, 0);
    view.read_with(cx, |view, _| {
        assert!(view.folds.text_full(key));
        assert!(
            view.rows
                .iter()
                .any(|(row, _)| matches!(row, Row::Stream(1, part) if *part != usize::MAX))
        );
    });
    view.update(cx, |view, cx| view.toggle_full(key, cx));
    let offset = text.len();
    text.push_str("A final paragraph.\n\n");
    feed_event(
        &view,
        cx,
        json!({"type":"text","text":{"turn":"next","offset":offset,"delta":"A final paragraph.\n\n"}}),
    );
    view.read_with(cx, |view, _| {
        assert!(view.folds.text_full(key));
        assert!(
            view.rows
                .iter()
                .any(|(row, _)| matches!(row, Row::Stream(1, part) if *part != usize::MAX))
        );
    });
    feed_event(
        &view,
        cx,
        json!({"type":"message","message":{"role":"assistant","text":text}}),
    );
    feed_event(
        &view,
        cx,
        json!({"type":"turn.end","turn_end":{"id":"next","status":"done"}}),
    );
    let saved = view.read_with(cx, |view, cx| {
        assert!(view.folds.text_full(key));
        let (local, _) = view.capture_local(cx);
        serde_json::to_value(local).unwrap()
    });
    assert!(saved["folds"].get("auto_full").is_none());
    let local: super::local::LocalState = serde_json::from_value(saved).unwrap();
    assert!(local.folds.auto_full.is_empty());
    view.update(cx, |view, cx| view.restore_local(local, "unsent draft", cx));
    view.read_with(cx, |view, _| assert!(view.folds.text_full(key)));
}

#[ev_gui::test]
fn answers_arriving_during_search_keep_their_reading_defaults(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "Initial answer.");
    view.update(cx, |view, cx| view.toggle_full(Key::top(0, 0), cx));
    cx.update(|window, cx| view.update(cx, |view, cx| view.start_feed_search(window, cx)));
    feed_event(
        &view,
        cx,
        json!({"type":"turn.start","turn_start":{"id":"next"}}),
    );
    feed_event(
        &view,
        cx,
        json!({"type":"text","text":{"turn":"next","offset":0,"delta":"A new answer.\n\n"}}),
    );
    feed_event(
        &view,
        cx,
        json!({"type":"message","message":{"role":"assistant","text":"A new answer.\n\n"}}),
    );
    view.update(cx, SessionView::cancel_feed_search);
    for _ in 0..3 {
        cx.redraw();
    }
    view.read_with(cx, |view, _| {
        assert!(view.feed_search.is_none());
        assert!(view.folds.text_full(Key::top(0, 0)));
        assert!(view.folds.text_full(Key::top(1, 0)));
    });
}

#[ev_gui::test]
fn chat_mermaid_drawing_opens_window_preview(cx: &mut TestAppContext) {
    let (_, cx) = session(cx, "```mermaid\nflowchart LR\nA --> B\n```");
    let switch = cx.debug_bounds("mermaid-switch").unwrap();
    cx.simulate_click(
        point(px(400.), switch.bottom() + px(40.)),
        Modifiers::default(),
    );
    cx.redraw();
    assert!(
        cx.debug_bounds("chat-diagram-preview").is_some(),
        "clicking a chat diagram must expand it"
    );
}

fn click_mermaid(cx: &mut VisualTestContext) {
    let switch = cx.debug_bounds("mermaid-switch").unwrap();
    cx.simulate_click(
        point(px(400.), switch.bottom() + px(40.)),
        Modifiers::default(),
    );
    cx.redraw();
}

#[ev_gui::test]
fn chat_diagram_dismissal_preserves_draft_focus_and_reading_position(cx: &mut TestAppContext) {
    use ev_gui::Focusable;
    let (view, cx) = session(cx, "```mermaid\nflowchart LR\nA --> B\n```");
    let before = view.read_with(cx, |view, _| view.list.logical_scroll_top());
    click_mermaid(cx);
    cx.update(|window, cx| {
        let view = view.read(cx);
        assert!(
            view.diagram_preview
                .as_ref()
                .unwrap()
                .focus
                .is_focused(window)
        );
        assert!(view.composer_hidden());
    });
    view.update(cx, |_, cx| cx.notify());
    cx.redraw();
    // the panel must absorb inside clicks, not dismiss through the backdrop.
    let panel = cx.debug_bounds("chat-diagram-panel").unwrap();
    cx.simulate_click(panel.center(), Modifiers::default());
    view.read_with(cx, |view, _| assert!(view.diagram_preview.is_some()));
    cx.simulate_keystrokes("escape");
    cx.redraw();
    cx.update(|window, cx| {
        let view = view.read(cx);
        assert!(view.diagram_preview.is_none());
        assert!(view.editor.read(cx).focus_handle(cx).is_focused(window));
        assert_eq!(view.editor.read(cx).text(), "unsent draft");
        let after = view.list.logical_scroll_top();
        assert_eq!(
            (after.item_ix, after.offset_in_item),
            (before.item_ix, before.offset_in_item)
        );
    });
    click_mermaid(cx);
    cx.simulate_click(point(px(1.), px(1.)), Modifiers::default());
    view.read_with(cx, |view, _| assert!(view.diagram_preview.is_none()));
    cx.update(|window, cx| {
        assert!(
            view.read(cx)
                .editor
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
    });
    click_mermaid(cx);
    let close = cx.debug_bounds("diagram-close").unwrap().center();
    cx.simulate_click(close, Modifiers::default());
    view.read_with(cx, |view, _| assert!(view.diagram_preview.is_none()));
}

#[ev_gui::test]
fn chat_source_switch_and_source_text_do_not_open_preview(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "```mermaid\nflowchart LR\nA --> B\n```");
    let switch = cx.debug_bounds("mermaid-switch").unwrap();
    cx.simulate_click(switch.center(), Modifiers::default());
    cx.redraw();
    view.read_with(cx, |view, _| {
        assert!(view.diagram_preview.is_none());
        assert_eq!(view.folds.sources.len(), 1);
    });
    cx.simulate_click(
        point(px(400.), switch.bottom() + px(20.)),
        Modifiers::default(),
    );
    view.read_with(cx, |view, _| assert!(view.diagram_preview.is_none()));
    cx.simulate_click(switch.center(), Modifiers::default());
    cx.redraw();
    click_mermaid(cx);
    view.read_with(cx, |view, _| assert!(view.diagram_preview.is_some()));
}

#[ev_gui::test]
fn chat_svg_expands_beyond_inline_cap_and_stays_inside_resized_window(cx: &mut TestAppContext) {
    let text = "```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 400 1600\"><rect width=\"400\" height=\"1600\" fill=\"red\"/></svg>\n```";
    let (view, cx) = session(cx, text);
    cx.simulate_resize(ev_gui::size(px(1200.), px(1400.)));
    cx.redraw();
    cx.run_until_parked();
    cx.redraw();
    let inline = cx.debug_bounds("svg-expand").unwrap();
    assert!(inline.size.height <= px(600.));
    let clip = cx.debug_bounds("answer-clip").unwrap();
    assert!(clip.size.height > px(crate::cards::disclosure::CAP));
    cx.simulate_click(
        point(inline.center().x, clip.center().y),
        Modifiers::default(),
    );
    cx.redraw();
    view.read_with(cx, |view, _| assert!(view.diagram_preview.is_some()));
    let panel = cx.debug_bounds("chat-diagram-panel").unwrap();
    assert!(
        panel.size.height > px(600.),
        "expanded SVG must not retain the inline height cap"
    );
    cx.simulate_resize(ev_gui::size(px(320.), px(240.)));
    cx.redraw();
    let panel = cx.debug_bounds("chat-diagram-panel").unwrap();
    assert!(panel.left() >= px(0.) && panel.top() >= px(0.));
    assert!(panel.right() <= px(320.) && panel.bottom() <= px(240.));
    cx.simulate_keystrokes("space");
    view.read_with(cx, |view, _| assert!(view.diagram_preview.is_none()));
}

#[ev_gui::test]
fn chat_preview_owns_source_across_cache_eviction_and_live_updates(cx: &mut TestAppContext) {
    let text = "```mermaid\nflowchart LR\nA --> B\n```";
    let (view, cx) = session(cx, text);
    click_mermaid(cx);
    let bounds = cx.debug_bounds("chat-diagram-panel").unwrap();
    for n in 0..260 {
        let source = format!("flowchart LR\nA{n} --> B{n}");
        crate::diagram::check(&source, crate::diagram::hash(&source)).unwrap();
    }
    view.update(cx, |view, cx| {
        let mut event = json!({"type":"turn.start","turn_start":{"id":"running"}});
        event["seq"] = (view.transcript.state.last_seq + 1).into();
        event["time"] = "2026-10-24T12:01:00Z".into();
        view.apply(
            vec![Followed::Signal(ev_client::Signal::Event(Box::new(
                serde_json::from_value(event).unwrap(),
            )))],
            cx,
        );
        // a direct composer Escape must never interrupt through a modal.
        view.escape(cx);
        assert_eq!(view.transcript.state.turn.as_deref(), Some("running"));
        assert!(view.diagram_preview.is_some());
    });
    // the evicted diagram is laid out again, on a worker.
    draw_laid_out(cx);
    assert_eq!(
        cx.debug_bounds("chat-diagram-panel").unwrap().size,
        bounds.size
    );
    cx.update(|window, cx| {
        assert!(
            view.read(cx)
                .diagram_preview
                .as_ref()
                .unwrap()
                .focus
                .is_focused(window)
        );
    });
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |view, _| {
        assert!(view.diagram_preview.is_none());
        assert_eq!(view.transcript.state.turn.as_deref(), Some("running"));
    });
}

#[ev_gui::test]
fn chat_streamed_nested_diagram_can_expand_before_message_arrives(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "Earlier answer");
    view.update(cx, |view, cx| {
        let text = "> ```mermaid\n> flowchart LR\n> A --> B\n> ```\n\nContinuing explanation.";
        let mut event = json!({"type":"turn.start","turn_start":{"id":"stream"}});
        event["seq"] = (view.transcript.state.last_seq + 1).into();
        event["time"] = "2026-10-24T12:01:00Z".into();
        view.apply(
            vec![Followed::Signal(ev_client::Signal::Event(Box::new(
                serde_json::from_value(event).unwrap(),
            )))],
            cx,
        );
        let mut user =
            json!({"type":"message","message":{"role":"user","text":"Explain this diagram"}});
        user["seq"] = (view.transcript.state.last_seq + 1).into();
        user["time"] = "2026-10-24T12:01:00Z".into();
        view.apply(
            vec![Followed::Signal(ev_client::Signal::Event(Box::new(
                serde_json::from_value(user).unwrap(),
            )))],
            cx,
        );
        let mut frame = json!({"type":"text","text":{"turn":"stream","offset":0,"delta":text}});
        frame["time"] = "2026-10-24T12:01:00Z".into();
        view.apply(
            vec![Followed::Signal(ev_client::Signal::Event(Box::new(
                serde_json::from_value(frame).unwrap(),
            )))],
            cx,
        );
    });
    draw_laid_out(cx);
    click_mermaid(cx);
    view.read_with(cx, |view, _| assert!(view.diagram_preview.is_some()));
}

#[ev_gui::test]
fn failed_svg_and_svg_source_are_not_expansion_targets(cx: &mut TestAppContext) {
    let (view, cx) = session(
        cx,
        "```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\"><script/></svg>\n```",
    );
    assert!(cx.debug_bounds("svg-error").is_some());
    assert!(cx.debug_bounds("svg-expand").is_none());
    let switch = cx.debug_bounds("svg-switch").unwrap();
    cx.simulate_click(
        point(px(400.), switch.bottom() + px(25.)),
        Modifiers::default(),
    );
    view.read_with(cx, |view, _| assert!(view.diagram_preview.is_none()));
    cx.simulate_click(switch.center(), Modifiers::default());
    cx.redraw();
    view.read_with(cx, |view, _| {
        assert!(view.diagram_preview.is_none());
        assert_eq!(view.folds.sources.len(), 1);
    });
}

#[ev_gui::test]
fn upward_scroll_after_bottom_overscroll_moves_before_repaint(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, &"a long answer on its own line\n".repeat(200));
    view.read_with(cx, |view, _| view.jump_to_latest());
    cx.redraw();
    cx.redraw();
    let position = point(px(500.), px(250.));
    cx.simulate_mouse_move(position, None, Modifiers::default());
    let before = view.read_with(cx, |view, _| view.list.scroll_px_offset_for_scrollbar().y);
    cx.simulate_events([-10000., 40.].map(|delta| {
        ev_gui::PlatformInput::ScrollWheel(ev_gui::ScrollWheelEvent {
            position,
            delta: ev_gui::ScrollDelta::Pixels(point(px(0.), px(delta))),
            ..Default::default()
        })
    }));
    view.read_with(cx, |view, _| {
        assert!(
            view.list.scroll_px_offset_for_scrollbar().y > before,
            "upward input must not repay prior bottom overscroll"
        );
        assert!(!view.at_tail.get());
    });
}

#[ev_gui::test]
fn even_a_fractional_upward_scroll_pauses_following(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, &"a long answer on its own line\n".repeat(200));
    view.read_with(cx, |view, _| view.jump_to_latest());
    cx.redraw();
    cx.redraw();
    feed_wheel(cx, 0.25);
    view.read_with(cx, |view, _| {
        assert!(
            !view.at_tail.get(),
            "upward intent must pause even within the bottom tolerance"
        );
        let before = view.list.logical_scroll_top();
        view.mark_latest_unseen();
        assert_eq!(view.list.logical_scroll_top().item_ix, before.item_ix);
        assert_eq!(
            view.list.logical_scroll_top().offset_in_item,
            before.offset_in_item
        );
    });
}

#[ev_gui::test]
fn wheel_intent_invalidates_latest_hint_before_content_changes(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, &"a long answer on its own line\n".repeat(200));
    view.read_with(cx, |view, _| view.jump_to_latest());
    cx.redraw();
    cx.redraw();
    let position = point(px(500.), px(250.));
    cx.simulate_mouse_move(position, None, Modifiers::default());
    let events = [0.25, -0.1, -10000., 0.25].map(|delta| {
        ev_gui::PlatformInput::ScrollWheel(ev_gui::ScrollWheelEvent {
            position,
            delta: ev_gui::ScrollDelta::Pixels(point(px(0.), px(delta))),
            ..Default::default()
        })
    });
    cx.simulate_events_with(events, |index, _, cx| {
        let session = view.read(cx);
        assert!(
            !session.at_tail.get(),
            "latest raw direction controls follow before deferred work"
        );
        if index == 0 {
            let before = session.list.logical_scroll_top();
            session.mark_latest_unseen();
            let after = session.list.logical_scroll_top();
            assert_eq!(before.item_ix, after.item_ix);
            assert_eq!(before.offset_in_item, after.offset_in_item);
        }
    });
}

#[ev_gui::test]
fn opening_short_feed_does_not_override_intervening_upward_intent(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "A short answer");
    view.update(cx, |view, _| {
        let ev_protocol::Entry::Turn(turn) = &mut view.transcript.entries[0] else {
            unreachable!()
        };
        turn.items.insert(
            0,
            ev_protocol::Item::User {
                seq: 1,
                time: chrono::DateTime::default(),
                text: "Last question".into(),
                input: String::new(),
                attachments: Vec::new(),
            },
        );
        view.relayout(true);
    });
    cx.redraw();
    cx.redraw();
    let position = point(px(500.), px(250.));
    cx.simulate_mouse_move(position, None, Modifiers::default());
    let events = [0., 0.25].map(|delta| {
        ev_gui::PlatformInput::ScrollWheel(ev_gui::ScrollWheelEvent {
            position,
            delta: ev_gui::ScrollDelta::Pixels(point(px(0.), px(delta))),
            ..Default::default()
        })
    });
    cx.simulate_events_with(events, |index, _, cx| {
        if index == 0 {
            view.update(cx, |view, cx| {
                view.opening = super::listing::Opening::Pending;
                view.at_tail.set(true);
                view.open_transcript(cx);
                assert!(!view.at_tail.get());
            });
        }
    });
    cx.run_until_parked();
    assert!(!view.read_with(cx, |view, _| view.at_tail.get()));
}

#[ev_gui::test]
fn upward_intent_pauses_even_when_list_reset_drops_movement(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, &"a long answer on its own line\n".repeat(200));
    view.read_with(cx, |view, _| view.jump_to_latest());
    cx.redraw();
    cx.redraw();
    let position = point(px(500.), px(250.));
    cx.simulate_mouse_move(position, None, Modifiers::default());
    view.read_with(cx, |view, _| view.list.reset(view.rows.len()));
    cx.simulate_events_with(
        [ev_gui::PlatformInput::ScrollWheel(
            ev_gui::ScrollWheelEvent {
                position,
                delta: ev_gui::ScrollDelta::Pixels(point(px(0.), px(1.))),
                ..Default::default()
            },
        )],
        |_, _, cx| assert!(!view.read(cx).at_tail.get()),
    );
}

#[ev_gui::test]
fn delayed_local_restore_cannot_override_upward_intent(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, &"a long answer on its own line\n".repeat(200));
    view.update(cx, |view, cx| {
        let (mut local, _) = view.capture_local(cx);
        local.tail = true;
        view.replayed = false;
        view.restore_local(local, "draft", cx);
    });
    feed_wheel(cx, 1.);
    let before = view.read_with(cx, |view, _| view.list.logical_scroll_top());
    view.update(cx, |view, cx| {
        view.replayed = true;
        view.apply_restored_anchor(cx);
        assert!(!view.at_tail.get());
        let after = view.list.logical_scroll_top();
        assert_eq!(before.item_ix, after.item_ix);
        assert_eq!(before.offset_in_item, after.offset_in_item);
    });
}

#[ev_gui::test]
fn deferred_search_exit_cannot_override_upward_intent(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, &"a long answer on its own line\n".repeat(200));
    let position = point(px(500.), px(250.));
    cx.simulate_mouse_move(position, None, Modifiers::default());
    let events = [0., 1.].map(|delta| {
        ev_gui::PlatformInput::ScrollWheel(ev_gui::ScrollWheelEvent {
            position,
            delta: ev_gui::ScrollDelta::Pixels(point(px(0.), px(delta))),
            ..Default::default()
        })
    });
    cx.simulate_events_with(events, |index, window, cx| {
        if index == 0 {
            view.update(cx, |view, cx| {
                view.find_feed(&super::FindFeed, window, cx);
                view.cancel_feed_search(cx);
                view.prepare_search(window, cx);
                assert!(view.search_follow.get());
            });
        }
    });
    view.read_with(cx, |view, _| {
        assert!(!view.search_follow.get());
        assert!(!view.at_tail.get());
    });
}

#[ev_gui::test]
fn pending_search_exit_cannot_override_upward_intent(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, &"a long answer on its own line\n".repeat(200));
    let position = point(px(500.), px(250.));
    cx.simulate_mouse_move(position, None, Modifiers::default());
    let events = [0., 1.].map(|delta| {
        ev_gui::PlatformInput::ScrollWheel(ev_gui::ScrollWheelEvent {
            position,
            delta: ev_gui::ScrollDelta::Pixels(point(px(0.), px(delta))),
            ..Default::default()
        })
    });
    cx.simulate_events_with(events, |index, window, cx| {
        if index == 0 {
            view.update(cx, |view, cx| {
                view.find_feed(&super::FindFeed, window, cx);
                view.cancel_feed_search(cx);
                assert!(view.search_follow.get());
            });
        } else {
            view.update(cx, |view, cx| view.prepare_search(window, cx));
        }
    });
    view.read_with(cx, |view, _| {
        assert!(!view.search_follow.get());
        assert!(!view.at_tail.get());
    });
}

#[ev_gui::test]
fn upward_intent_during_search_is_sticky_after_search_exit(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, &"a long answer on its own line\n".repeat(200));
    let position = point(px(500.), px(250.));
    cx.simulate_mouse_move(position, None, Modifiers::default());
    let events = [0., 1., 0.].map(|delta| {
        ev_gui::PlatformInput::ScrollWheel(ev_gui::ScrollWheelEvent {
            position,
            delta: ev_gui::ScrollDelta::Pixels(point(px(0.), px(delta))),
            ..Default::default()
        })
    });
    cx.simulate_events_with(events, |index, window, cx| {
        view.update(cx, |view, cx| match index {
            0 => view.find_feed(&super::FindFeed, window, cx),
            1 => assert!(!view.capture_local(cx).0.tail),
            _ => {
                view.cancel_feed_search(cx);
                view.prepare_search(window, cx);
            }
        });
    });
    view.read_with(cx, |view, _| {
        assert!(!view.search_follow.get());
        assert!(!view.at_tail.get());
    });
}

#[ev_gui::test]
fn horizontal_scroll_does_not_resume_a_paused_short_feed(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "A short answer");
    cx.simulate_click(point(px(500.), px(250.)), Modifiers::default());
    cx.redraw();
    assert!(!view.read_with(cx, |view, _| view.at_tail.get()));
    let position = point(px(500.), px(250.));
    cx.simulate_event(ev_gui::ScrollWheelEvent {
        position,
        delta: ev_gui::ScrollDelta::Pixels(point(px(10.), px(0.))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(
        !view.read_with(cx, |view, _| view.at_tail.get()),
        "horizontal input cannot grant follow intent"
    );
}

#[ev_gui::test]
fn feed_wheel_yields_within_last_row_and_never_resumes_following(cx: &mut TestAppContext) {
    let text = "a long answer on its own line\n".repeat(200);
    let (view, cx) = session(cx, &text);
    view.read_with(cx, |view, _| view.jump_to_latest());
    cx.redraw();
    cx.redraw();
    let wheel = |cx: &mut VisualTestContext, delta| {
        let at = point(px(500.), px(250.));
        cx.simulate_mouse_move(at, None, Modifiers::default());
        cx.simulate_event(ev_gui::ScrollWheelEvent {
            position: at,
            delta: ev_gui::ScrollDelta::Pixels(point(px(0.), px(delta))),
            ..Default::default()
        });
        cx.run_until_parked();
        cx.redraw();
    };
    wheel(cx, 40.);
    view.read_with(cx, |view, _| {
        assert!(
            !view.at_tail.get(),
            "scrolling up within the last row pauses following"
        );
        let before = view.list.logical_scroll_top();
        view.mark_latest_unseen();
        let after = view.list.logical_scroll_top();
        assert_eq!(before.item_ix, after.item_ix);
        assert_eq!(before.offset_in_item, after.offset_in_item);
    });
    wheel(cx, -10.);
    view.read_with(cx, |view, _| {
        assert!(
            !view.at_tail.get(),
            "a partial downward scroll must not resume following"
        );
    });
    wheel(cx, -10000.);
    view.read_with(cx, |view, _| {
        assert!(
            !view.at_tail.get(),
            "even reaching the bottom does not grant follow intent"
        );
    });
}

#[ev_gui::test]
fn reading_click_preserves_position_and_jump_reveals_latest(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, &"a long answer on its own line\n".repeat(200));
    cx.simulate_click(point(px(500.), px(250.)), Modifiers::default());
    cx.redraw();
    view.read_with(cx, |view, _| assert!(!view.at_tail.get()));
    let before = view.read_with(cx, |view, _| view.list.logical_scroll_top());
    view.update(cx, |view, cx| {
        let event = json!({"seq":view.transcript.state.last_seq + 1,
            "time":"2026-10-25T15:00:00Z", "type":"turn.start", "turn_start":{"id":"next"}});
        view.apply(
            vec![Followed::Signal(ev_client::Signal::Event(Box::new(
                serde_json::from_value(event).unwrap(),
            )))],
            cx,
        );
    });
    cx.redraw();
    view.read_with(cx, |view, _| {
        let after = view.list.logical_scroll_top();
        assert_eq!(before.item_ix, after.item_ix);
        assert_eq!(before.offset_in_item, after.offset_in_item);
    });
    let chunk = "new streamed answer\n".repeat(100);
    view.update(cx, |view, cx| {
        let event = json!({"time":"2026-10-25T15:00:00Z", "type":"text",
            "text":{"turn":"next","offset":0,"delta":chunk}});
        view.apply(
            vec![Followed::Signal(ev_client::Signal::Event(Box::new(
                serde_json::from_value(event).unwrap(),
            )))],
            cx,
        );
    });
    cx.redraw();
    view.read_with(cx, |view, _| {
        let after = view.list.logical_scroll_top();
        assert_eq!(before.item_ix, after.item_ix);
        assert_eq!(before.offset_in_item, after.offset_in_item);
    });
    let jump = cx
        .debug_bounds("jump-to-latest")
        .expect("paused reader has a return action");
    cx.simulate_click(jump.center(), Modifiers::default());
    cx.redraw();
    view.read_with(cx, |view, _| assert!(view.at_tail.get()));
}

#[ev_gui::test]
fn wheel_paused_reader_stays_put_while_tool_calls_arrive(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, &"a long answer on its own line\n".repeat(200));
    view.update(cx, |view, _| {
        view.transcript.state.turn = Some("t".into());
        let ev_protocol::Entry::Turn(turn) = &mut view.transcript.entries[0] else {
            unreachable!()
        };
        turn.end = None;
    });
    view.read_with(cx, |view, _| view.jump_to_latest());
    cx.redraw();
    cx.redraw();
    feed_wheel(cx, 40.);
    let (before, painted_top) = view.read_with(cx, |view, _| {
        let top = view.list.logical_scroll_top();
        (top, view.list.bounds_for_item(top.item_ix).unwrap().top())
    });
    for call in 0u16..8 {
        feed_event(
            &view,
            cx,
            json!({"type":"message","message":{"role":"assistant",
            "tool_calls":[{"id":format!("c{call}"),"name":"shell","arguments":{"command":"echo hello"}}]}}),
        );
        cx.simulate_event(ev_gui::ScrollWheelEvent {
            position: point(px(500.), px(250.)),
            delta: ev_gui::ScrollDelta::Pixels(point(px(0.), px(1.))),
            ..Default::default()
        });
        cx.redraw();
        feed_event(
            &view,
            cx,
            json!({"type":"message","message":{"role":"tool",
            "tool_call_id":format!("c{call}"),"text":"hello", "facts":{"process":{"exit_code":0}}}}),
        );
        cx.redraw();
        cx.redraw();
        view.read_with(cx, |view, _| {
            assert!(!view.at_tail.get());
            let after = view.list.logical_scroll_top();
            assert_eq!(before.item_ix, after.item_ix, "call {call}");
            assert!(
                (before.offset_in_item - px(f32::from(call + 1)) - after.offset_in_item).abs()
                    < px(0.5),
                "call {call}: {before:?} -> {after:?}"
            );
            let painted_after = view.list.bounds_for_item(after.item_ix).unwrap().top();
            assert!((painted_after - painted_top - px(f32::from(call + 1))).abs() < px(0.5));
        });
    }
}

#[ev_gui::test]
fn latest_control_stays_on_the_reading_edge_and_supports_keyboard(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "Recorded reply.");
    for width in [1800., 680.] {
        cx.simulate_resize(ev_gui::size(px(width), px(860.)));
        view.update(cx, |view, cx| {
            view.at_tail.set(false);
            view.panes.redraw_transcript(cx);
        });
        cx.redraw();
        let jump = cx.debug_bounds("jump-to-latest").unwrap();
        let composer = cx.debug_bounds("session-composer").unwrap();
        assert!(
            jump.left() >= composer.left() && jump.right() <= composer.right(),
            "{jump:?} vs {composer:?}"
        );
        assert!(jump.size.height <= px(30.));
        cx.update(|window, _| {
            window.blur();
            window.focus_next();
        });
        crate::cards::press(cx, "enter");
        cx.redraw();
        view.read_with(cx, |view, _| {
            assert!(view.at_tail.get(), "keyboard performs a one-shot jump");
            assert!(view.latest_jump.get().is_none(), "short content settles");
        });
        assert!(cx.debug_bounds("jump-to-latest").is_none());
    }
}

#[ev_gui::test]
fn stop_moves_to_composer_and_remains_reachable_without_it(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "answer");
    view.update(cx, |view, cx| {
        view.transcript.state.turn = Some("running".into());
        cx.notify();
    });
    cx.redraw();
    let stop = cx
        .debug_bounds("composer-stop-button")
        .expect("running turn has Stop");
    let composer = cx.debug_bounds("session-composer").unwrap();
    assert!(stop.top() >= composer.top() && stop.bottom() <= composer.bottom());
    assert!(cx.debug_bounds("stop").is_none(), "one Stop at a time");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.find_feed(&super::FindFeed, window, cx));
    });
    for editing in [true, false] {
        view.update(cx, |view, cx| {
            view.feed_search.as_mut().unwrap().editing = editing;
            cx.notify();
        });
        cx.redraw();
        let stop = cx
            .debug_bounds("composer-stop-button")
            .expect("search footer retains Stop");
        let footer = cx.debug_bounds("composer-footer").unwrap();
        assert!(stop.top() >= footer.top() && stop.bottom() <= footer.bottom());
        assert!(cx.debug_bounds("stop").is_none(), "one Stop at a time");
        assert!(cx.debug_bounds("composer-mode-indicator-Search").is_some());
    }
    view.update(cx, |view, cx| {
        view.changing.open = true;
        cx.notify();
    });
    cx.redraw();
    assert!(cx.debug_bounds("composer-stop-button").is_none());
    let stop = cx
        .debug_bounds("stop")
        .expect("hidden search retains header Stop");
    let bar = cx.debug_bounds("session-bar").unwrap();
    assert!(stop.top() >= bar.top() && stop.bottom() <= bar.bottom());
}

#[ev_gui::test]
fn saved_thread_opens_at_last_question_but_short_turns_follow_the_end(cx: &mut TestAppContext) {
    for long in [true, false] {
        let (view, cx) = session(cx, "old answer");
        view.update(cx, |view, cx| {
            let text = if long { "answer paragraph\n\n".repeat(200) } else { "short answer".into() };
            let events: Vec<ev_protocol::Event> = [
                json!({"type":"session","session":{"id":"saved","cwd":"/w"}}),
                json!({"type":"input","input":{"id":"i","text":"Last question","mode":"queue"}}),
                json!({"type":"turn.start","turn_start":{"id":"t"}}),
                json!({"type":"message","message":{"role":"user","text":"Last question","input":"i"}}),
                json!({"type":"message","message":{"role":"assistant","text":text}}),
                json!({"type":"turn.end","turn_end":{"id":"t","status":"done"}}),
            ].into_iter().enumerate().map(|(ix, mut event)| {
                event["seq"] = (ix + 1).into();
                event["time"] = "2026-10-25T15:00:00Z".into();
                serde_json::from_value(event).unwrap()
            }).collect();
            view.transcript = Transcript::from_events(&events);
            view.folds.open.extend(view.turn_entries());
            if long { view.folds.full.insert(Key::top(0, 1)); }
            view.relayout(true);
            view.opening = super::listing::Opening::Pending;
            view.at_tail.set(true);
            cx.notify();
        });
        cx.redraw();
        cx.run_until_parked();
        cx.redraw();
        view.read_with(cx, |view, _| {
            assert_eq!(view.at_tail.get(), !long);
            if long {
                let question = view
                    .rows
                    .iter()
                    .position(|(row, _)| matches!(row, rows::Row::Item(_, 0)))
                    .unwrap();
                assert_eq!(view.list.logical_scroll_top().item_ix, question);
            }
        });
    }
}

#[ev_gui::test]
fn running_thread_opens_once_at_latest_request_and_passive_updates_stay_put(
    cx: &mut TestAppContext,
) {
    let (view, cx) =
        cx.add_window_view(|_, cx| crate::session::closed_view("machine", "running", cx));
    cx.simulate_resize(ev_gui::size(px(1000.), px(700.)));
    feed_event(
        &view,
        cx,
        json!({"type":"session","session":{"id":"running","cwd":"/w"}}),
    );
    for turn in 0..10 {
        feed_event(
            &view,
            cx,
            json!({"type":"turn.start","turn_start":{"id":format!("t{turn}")}}),
        );
        feed_event(
            &view,
            cx,
            json!({"type":"message","message":{"role":"user","text":format!("Request {turn}")}}),
        );
        feed_event(
            &view,
            cx,
            json!({"type":"message","message":{"role":"assistant","text":"answer paragraph\n\n".repeat(100)}}),
        );
        if turn < 9 {
            feed_event(
                &view,
                cx,
                json!({"type":"turn.end","turn_end":{"id":format!("t{turn}"),"status":"done"}}),
            );
        }
    }
    cx.redraw();
    view.read_with(cx, |view, _| {
        assert!(!view.replayed);
        assert_eq!(view.list.logical_scroll_top().item_ix, 0);
    });
    feed_event(&view, cx, json!({"type":"live","live":{}}));
    for _ in 0..4 {
        cx.run_until_parked();
        cx.redraw();
    }
    let question = view.read_with(cx, |view, _| {
        assert_eq!(view.transcript.state.turn.as_deref(), Some("t9"));
        assert!(view.restore_anchor.is_none());
        assert_eq!(view.scroll_intent_generation.get(), 0);
        let question = view
            .rows
            .iter()
            .position(|(row, _)| *row == rows::Row::Item(9, 0))
            .unwrap();
        assert!(
            question > 20,
            "the latest request is well below the initial viewport"
        );
        assert_eq!(view.list.logical_scroll_top().item_ix, question);
        let bounds = view
            .list
            .bounds_for_item(question)
            .expect("latest request was rendered");
        let viewport = view.list.viewport_bounds();
        assert!(
            bounds.top() >= viewport.top() && bounds.bottom() <= viewport.bottom(),
            "{bounds:?} outside {viewport:?}"
        );
        question
    });
    let before = view.read_with(cx, |view, _| view.list.logical_scroll_top());
    for event in [
        json!({"type":"text","text":{"turn":"t9","offset":0,"delta":"more live content\n\n".repeat(100)}}),
        json!({"type":"message","message":{"role":"assistant","text":"final answer\n\n".repeat(100)}}),
        json!({"type":"turn.end","turn_end":{"id":"t9","status":"done"}}),
        json!({"type":"turn.start","turn_start":{"id":"passive-next"}}),
        json!({"type":"message","message":{"role":"user","text":"Another request from elsewhere"}}),
    ] {
        feed_event(&view, cx, event);
        cx.run_until_parked();
        cx.redraw();
        view.read_with(cx, |view, _| {
            let after = view.list.logical_scroll_top();
            assert_eq!(
                (after.item_ix, after.offset_in_item),
                (before.item_ix, before.offset_in_item)
            );
            let bounds = view.list.bounds_for_item(question).unwrap();
            assert!(bounds.top() >= view.list.viewport_bounds().top());
        });
    }
}

#[ev_gui::test]
fn explicit_latest_does_not_follow_new_content(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, &"a long answer on its own line\n".repeat(200));
    for round in 0..3 {
        let jump = cx
            .debug_bounds("jump-to-latest")
            .expect("content exposes Jump");
        let generation = view.read_with(cx, |view, _| {
            *view.shift.borrow_mut() = Some(crate::markdown::column::PendingShift::default());
            view.scroll_intent_generation.get()
        });
        if round == 0 {
            cx.update(|window, _| {
                window.blur();
                window.focus_next();
            });
            crate::cards::press(cx, "enter");
        } else {
            cx.simulate_click(jump.center(), Modifiers::default());
        }
        cx.redraw();
        cx.redraw();
        assert!(
            cx.debug_bounds("jump-to-latest").is_none(),
            "round {round}, hint={}, generation={}",
            view.read_with(cx, |view, _| view.at_tail.get()),
            view.read_with(cx, |view, _| view.scroll_intent_generation.get())
        );
        let before = view.read_with(cx, |view, _| {
            assert_eq!(view.scroll_intent_generation.get(), generation + 1);
            assert!(view.at_tail.get());
            assert!(view.shift.borrow().is_none());
            view.list.logical_scroll_top()
        });
        feed_event(
            &view,
            cx,
            json!({"type":"turn.start","turn_start":{"id":format!("next{round}")}}),
        );
        feed_event(
            &view,
            cx,
            json!({"type":"text","text":{"turn":format!("next{round}"),"offset":0,"delta":"new answer\n".repeat(100)}}),
        );
        cx.redraw();
        view.read_with(cx, |view, _| {
            let after = view.list.logical_scroll_top();
            assert_eq!(
                (after.item_ix, after.offset_in_item),
                (before.item_ix, before.offset_in_item)
            );
        });
        assert!(cx.debug_bounds("jump-to-latest").is_some());
        feed_event(
            &view,
            cx,
            json!({"type":"message","message":{"role":"assistant","text":"new answer\n".repeat(100)}}),
        );
        cx.redraw();
        let before = view.read_with(cx, |view, _| view.list.logical_scroll_top());
        feed_event(
            &view,
            cx,
            json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":format!("c{round}"),"name":"shell","arguments":{"command":"echo hello"}}]}}),
        );
        cx.redraw();
        view.read_with(cx, |view, _| {
            let after = view.list.logical_scroll_top();
            assert_eq!(
                (after.item_ix, after.offset_in_item),
                (before.item_ix, before.offset_in_item)
            );
        });
        feed_event(
            &view,
            cx,
            json!({"type":"turn.end","turn_end":{"id":format!("next{round}"),"status":"done"}}),
        );
        cx.redraw();
    }
}

#[ev_gui::test]
fn saved_legacy_tail_restores_actual_offset(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, &"a long answer on its own line\n".repeat(200));
    let top = ev_gui::ListOffset {
        item_ix: 1,
        offset_in_item: px(80.),
    };
    view.update(cx, |view, cx| {
        view.restore_local(
            super::local::LocalState {
                row: top.item_ix,
                offset: f32::from(top.offset_in_item),
                tail: true,
                folds: view.folds.clone(),
                ..Default::default()
            },
            "unsent draft",
            cx,
        );
    });
    cx.redraw();
    cx.run_until_parked();
    cx.redraw();
    view.read_with(cx, |view, _| {
        let actual = view.list.logical_scroll_top();
        assert_eq!(
            (actual.item_ix, actual.offset_in_item),
            (top.item_ix, top.offset_in_item)
        );
        assert!(!view.at_tail.get());
    });
    assert!(cx.debug_bounds("jump-to-latest").is_some());
}

#[ev_gui::test]
fn explicit_latest_reaches_real_bottom_of_cold_lazy_answer(cx: &mut TestAppContext) {
    use std::fmt::Write as _;

    let (view, cx) = session(cx, "Earlier answer.");
    let mut text = String::new();
    for ix in 0..150 {
        writeln!(
            text,
            "Paragraph {ix}: {}\n",
            "words that wrap ".repeat(10 + ix % 9)
        )
        .unwrap();
    }
    feed_event(
        &view,
        cx,
        json!({"type":"turn.start","turn_start":{"id":"cold"}}),
    );
    feed_event(
        &view,
        cx,
        json!({"type":"message","message":{"role":"assistant","text":text}}),
    );
    view.update(cx, |view, cx| {
        view.jump_to_latest();
        view.panes.redraw_transcript(cx);
    });
    for _ in 0..24 {
        cx.redraw();
    }
    view.read_with(cx, |view, _| {
        let bottom = view
            .list
            .bounds_for_item(view.rows.len() - 1)
            .unwrap()
            .bottom()
            + px(super::TRANSCRIPT_BOTTOM_PADDING);
        assert!(
            (bottom - view.list.viewport_bounds().bottom()).abs() <= px(1.),
            "actual bottom {bottom:?}, viewport {:?}",
            view.list.viewport_bounds()
        );
    });
}

#[ev_gui::test]
fn pending_latest_correction_yields_to_reveal(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, &"a long answer\n".repeat(200));
    let before = view.update(cx, |view, cx| {
        view.jump_to_latest();
        view.settle_latest_jump(cx);
        let entry = view.turn_entries()[0];
        view.reveal((entry, 0), cx);
        assert!(view.latest_jump.get().is_none());
        view.list.logical_scroll_top()
    });
    for _ in 0..4 {
        cx.redraw();
    }
    view.read_with(cx, |view, _| {
        let after = view.list.logical_scroll_top();
        assert_eq!(
            (after.item_ix, after.offset_in_item),
            (before.item_ix, before.offset_in_item)
        );
    });
}

#[ev_gui::test]
fn pending_latest_correction_yields_to_search(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, &"a long answer\n".repeat(200));
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_latest();
            view.settle_latest_jump(cx);
            view.start_feed_search(window, cx);
            assert!(view.feed_search.is_some());
            assert!(view.latest_jump.get().is_none());
        });
    });
    for _ in 0..4 {
        cx.redraw();
    }
    view.read_with(cx, |view, _| {
        assert!(view.latest_jump.get().is_none());
        assert!(!view.at_tail.get());
    });
}

#[ev_gui::test]
fn pending_latest_correction_yields_to_new_text(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, &"a long answer\n".repeat(200));
    feed_event(
        &view,
        cx,
        json!({"type":"turn.start","turn_start":{"id":"stream"}}),
    );
    let before = view.update(cx, |view, cx| {
        view.jump_to_latest();
        view.settle_latest_jump(cx);
        // a valid measured offset distinguishes cancellation from past-end clamping.
        view.list.scroll_to(ev_gui::ListOffset { item_ix: 1, offset_in_item: px(80.) });
        let value = json!({"type":"text","time":"2026-10-25T15:00:00Z","text":{"turn":"stream","offset":0,"delta":"New text\n".repeat(100)}});
        view.apply(vec![Followed::Signal(ev_client::Signal::Event(Box::new(serde_json::from_value(value).unwrap())))], cx);
        assert!(view.latest_jump.get().is_none());
        view.list.logical_scroll_top()
    });
    for _ in 0..4 {
        cx.redraw();
    }
    view.read_with(cx, |view, _| {
        let after = view.list.logical_scroll_top();
        assert_eq!(
            (after.item_ix, after.offset_in_item),
            (before.item_ix, before.offset_in_item)
        );
        assert!(view.latest_jump.get().is_none());
    });
}

#[ev_gui::test]
fn pending_latest_correction_yields_to_wheel(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, &"a long answer\n".repeat(200));
    let position = point(px(500.), px(250.));
    cx.simulate_mouse_move(position, None, Modifiers::default());
    let mut before = None;
    let events = [0., 40.].map(|delta| {
        ev_gui::PlatformInput::ScrollWheel(ev_gui::ScrollWheelEvent {
            position,
            delta: ev_gui::ScrollDelta::Pixels(point(px(0.), px(delta))),
            ..Default::default()
        })
    });
    cx.simulate_events_with(events, |index, _, cx| {
        if index == 0 {
            view.update(cx, |view, cx| {
                view.jump_to_latest();
                view.settle_latest_jump(cx);
            });
        } else {
            before = Some(view.read_with(cx, |view, _| view.list.logical_scroll_top()));
        }
    });
    cx.run_until_parked();
    for _ in 0..4 {
        cx.redraw();
    }
    view.read_with(cx, |view, _| {
        let before = before.unwrap();
        let after = view.list.logical_scroll_top();
        assert_eq!(
            (after.item_ix, after.offset_in_item),
            (before.item_ix, before.offset_in_item)
        );
        assert!(view.latest_jump.get().is_none());
        assert!(!view.at_tail.get());
    });
}

#[ev_gui::test]
fn pending_latest_correction_yields_to_horizontal_wheel(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, &"a long answer\n".repeat(200));
    let position = point(px(500.), px(250.));
    cx.simulate_mouse_move(position, None, Modifiers::default());
    let mut before = None;
    let events = [0., 40.].map(|delta| {
        ev_gui::PlatformInput::ScrollWheel(ev_gui::ScrollWheelEvent {
            position,
            delta: ev_gui::ScrollDelta::Pixels(point(px(delta), px(0.))),
            ..Default::default()
        })
    });
    cx.simulate_events_with(events, |index, _, cx| {
        if index == 0 {
            view.update(cx, |view, cx| {
                view.jump_to_latest();
                view.settle_latest_jump(cx);
                // compare a measured reading position, not an unresolved past-end jump.
                view.list.scroll_to(ev_gui::ListOffset {
                    item_ix: 1,
                    offset_in_item: px(80.),
                });
            });
        } else {
            before = Some(view.read_with(cx, |view, _| view.list.logical_scroll_top()));
        }
    });
    cx.run_until_parked();
    for _ in 0..4 {
        cx.redraw();
    }
    view.read_with(cx, |view, _| {
        let before = before.unwrap();
        let after = view.list.logical_scroll_top();
        assert_eq!(
            (after.item_ix, after.offset_in_item),
            (before.item_ix, before.offset_in_item)
        );
        assert!(view.latest_jump.get().is_none());
        assert!(!view.at_tail.get());
    });
}

#[ev_gui::test]
fn paused_narration_stays_put_when_preceding_terminal_grows(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "Earlier answer.");
    feed_event(
        &view,
        cx,
        json!({"type":"turn.start","turn_start":{"id":"shell-turn"}}),
    );
    feed_event(
        &view,
        cx,
        json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"build","name":"shell","arguments":{"action":"run","command":"cargo test"}}]}}),
    );
    feed_event(
        &view,
        cx,
        json!({"type":"message","message":{"role":"tool","tool_call_id":"build","text":json!({"id":"sh-demo","running":true,"exit_code":null,"output":"starting\n"}).to_string()}}),
    );
    feed_event(
        &view,
        cx,
        json!({"type":"message","message":{"role":"assistant","text":"| Unchanged narration | Value |\n|---|---|\n| Reading marker | 42 |"}}),
    );
    feed_event(
        &view,
        cx,
        json!({"type":"message","message":{"role":"assistant","text":"Content below the marker.\n\n".repeat(100)}}),
    );
    view.update(cx, |view, cx| {
        view.folds.open.extend(view.turn_entries());
        view.list.scroll_to(ev_gui::ListOffset {
            item_ix: 0,
            offset_in_item: px(0.),
        });
        view.at_tail.set(false);
        view.panes.redraw_transcript(cx);
    });
    for _ in 0..4 {
        cx.redraw();
    }
    let header = cx
        .debug_bounds("terminal-header")
        .expect("terminal header painted");
    cx.simulate_click(header.center(), Modifiers::default());
    for _ in 0..4 {
        cx.redraw();
    }
    let terminal = cx
        .debug_bounds("process-terminal")
        .expect("terminal painted");
    let marker = cx
        .debug_bounds("table-viewport")
        .expect("narration marker painted");
    let viewport = view.read_with(cx, |view, _| view.list.viewport_bounds());
    assert!(marker.top() >= viewport.top() && marker.bottom() <= viewport.bottom());
    feed_wheel(cx, -80.);
    let down = cx
        .debug_bounds("table-viewport")
        .expect("marker after downward wheel");
    assert!(
        (down.top() - marker.top() + px(80.)).abs() <= px(1.),
        "content below must permit scrolling"
    );
    feed_wheel(cx, 10.);
    let marker = cx
        .debug_bounds("table-viewport")
        .expect("marker after upward wheel");
    view.read_with(cx, |view, _| assert!(!view.at_tail.get()));
    for i in 0..2 {
        let call = format!("poll-{i}");
        feed_event(
            &view,
            cx,
            json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":call,"name":"shell","arguments":{"action":"poll","id":"sh-demo"}}]}}),
        );
        let output = "new output line\n".repeat(3);
        feed_event(
            &view,
            cx,
            json!({"type":"message","message":{"role":"tool","tool_call_id":call,"text":json!({"id":"sh-demo","running":true,"exit_code":null,"output":output}).to_string()}}),
        );
        cx.run_until_parked();
        for _ in 0..4 {
            cx.redraw();
        }
        let after = cx
            .debug_bounds("table-viewport")
            .expect("marker remains painted");
        let terminal_after = cx
            .debug_bounds("process-terminal")
            .expect("terminal remains painted");
        assert!(
            terminal_after.size.height > terminal.size.height,
            "terminal must grow"
        );
        assert!(
            (after.top() - marker.top()).abs() <= px(1.),
            "marker moved after terminal output"
        );
    }
}

#[ev_gui::test]
fn child_terminal_growth_keeps_paused_narration(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, "Earlier answer.");
    let (call, _wake) = view.update(cx, |view, cx| {
        let wake = view.stage_inline_child(cx);
        view.changing.open = false;
        let call = *view.children.keys().next().unwrap();
        let events = [
            json!({"type":"session","session":{"id":"child","cwd":"/w"}}),
            json!({"type":"turn.start","turn_start":{"id":"child-turn"}}),
            json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"build","name":"shell","arguments":{"action":"run","command":"cargo test"}}]}}),
            json!({"type":"message","message":{"role":"tool","tool_call_id":"build","text":json!({"id":"sh-child","running":true,"exit_code":null,"output":"starting\n"}).to_string()}}),
            json!({"type":"message","message":{"role":"assistant","text":"| Reading marker | Value |\n|---|---|\n| Unchanged child narration | 42 |"}}),
            json!({"type":"message","message":{"role":"assistant","text":"Enough content below the reading marker.\n\n".repeat(50)}}),
        ]
        .into_iter()
        .enumerate()
        .map(|(ix, mut value)| {
            value["seq"] = (ix + 1).into();
            value["time"] = "2026-10-29T12:00:00Z".into();
            serde_json::from_value(value).unwrap()
        })
        .collect::<Vec<ev_protocol::Event>>();
        view.children.get_mut(&call).unwrap().transcript =
            ev_protocol::Transcript::from_events(&events);
        view.folds = Folds::default();
        view.folds.open.extend(view.turn_entries());
        view.folds.calls.insert(Key::top(call.0, call.1));
        view.folds.full.insert(Key::child(call, 0, 2));
        view.relayout(true);
        let ix = view
            .rows
            .iter()
            .position(|row| row.0 == Row::Child(call, rows::Step::Item(0, 0)))
            .unwrap();
        view.list.scroll_to(ev_gui::ListOffset {
            item_ix: ix,
            offset_in_item: px(10.),
        });
        view.at_tail.set(false);
        cx.notify();
        (call, wake)
    });
    cx.redraw();
    cx.redraw();
    let header = cx.debug_bounds("terminal-header").unwrap();
    cx.simulate_click(header.center(), Modifiers::default());
    cx.redraw();
    cx.redraw();
    let before = cx.debug_bounds("table-viewport").unwrap();
    let terminal = cx.debug_bounds("process-terminal").unwrap();
    let viewport = view.read_with(cx, |view, _| view.list.viewport_bounds());
    assert!(before.top() >= viewport.top() && before.bottom() <= viewport.bottom());
    view.read_with(cx, |view, _| assert!(!view.at_tail.get()));
    let mut expected_top = before.top();
    for (poll, x, y) in [
        ("poll-1", 0., 0.),
        ("poll-2", 0., -5.),
        ("poll-3", 0., 5.),
        ("poll-4", 20., 0.),
    ] {
        let events = [point(px(0.), px(0.)), point(px(x), px(y))].map(|delta| {
            ev_gui::PlatformInput::ScrollWheel(ev_gui::ScrollWheelEvent {
                position: point(viewport.right() - px(2.), viewport.top() + px(100.)),
                delta: ev_gui::ScrollDelta::Pixels(delta),
                ..Default::default()
            })
        });
        cx.simulate_events_with(events, |index, _, cx| {
            if index != 0 { return; }
            view.update(cx, |view, cx| {
            let seq = view.children[&call].transcript.state.last_seq;
            let batch = [
                json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":poll,"name":"shell","arguments":{"action":"poll","id":"sh-child"}}]}}),
                json!({"type":"message","message":{"role":"tool","tool_call_id":poll,"text":json!({"id":"sh-child","running":true,"exit_code":null,"output":"new output line\n".repeat(3)}).to_string()}}),
            ]
            .into_iter()
            .enumerate()
            .map(|(ix, mut value)| {
                value["seq"] = (seq + ix as u64 + 1).into();
                value["time"] = "2026-10-29T12:00:01Z".into();
                Followed::Signal(ev_client::Signal::Event(Box::new(
                    serde_json::from_value(value).unwrap(),
                )))
            })
            .collect();
            view.child_changed(call, batch, cx);
            });
        });
        expected_top += px(y);
        cx.redraw();
        cx.redraw();
        let after = cx.debug_bounds("table-viewport").unwrap();
        let height = cx.debug_bounds("process-terminal").unwrap().size.height;
        assert!(height > terminal.size.height, "terminal must grow");
        assert!(
            (after.top() - expected_top).abs() <= px(1.),
            "child output moved narration away from the wheel position by {:?}",
            after.top() - expected_top
        );
    }
}

#[ev_gui::test]
fn passive_row_removal_preserves_visible_narration(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, &"Earlier paragraph.\n\n".repeat(4));
    for event in [
        json!({"type":"turn.start","turn_start":{"id":"next"}}),
        json!({"type":"message","message":{"role":"assistant","text":"| Reading marker | Value |\n|---|---|\n| Stable narration | 42 |"}}),
        json!({"type":"message","message":{"role":"assistant","text":"Content below.\n\n".repeat(50)}}),
    ] {
        feed_event(&view, cx, event);
    }
    view.update(cx, |view, cx| {
        view.folds.open.extend(view.turn_entries());
        view.folds
            .full
            .extend([Key::top(0, 0), Key::top(1, 0), Key::top(1, 1)]);
        view.relayout(false);
        let ix = view
            .rows
            .iter()
            .position(|row| row.0 == Row::Item(0, 0))
            .unwrap();
        view.list.scroll_to(ev_gui::ListOffset {
            item_ix: ix,
            offset_in_item: px(50.),
        });
        view.mark_latest_unseen();
        cx.notify();
    });
    for _ in 0..4 {
        cx.redraw();
    }
    let before = cx.debug_bounds("table-viewport").unwrap();
    view.update(cx, |view, cx| {
        let ix = view
            .rows
            .iter()
            .position(|row| row.0 == Row::Turn(1))
            .unwrap();
        view.splice_after_events(ix..ix + 1, &[]);
        view.rows.remove(ix);
        cx.notify();
    });
    for _ in 0..4 {
        cx.redraw();
    }
    let after = cx.debug_bounds("table-viewport").unwrap();
    assert!(
        (after.top() - before.top()).abs() <= px(1.),
        "removal moved narration by {:?}",
        after.top() - before.top()
    );
}

#[ev_gui::test]
fn whitespace_live_keeps_previous_answer_latest(cx: &mut TestAppContext) {
    let (view, cx) = session(cx, &"meaningful answer ".repeat(500));
    feed_event(
        &view,
        cx,
        json!({"type":"turn.start","turn_start":{"id":"next"}}),
    );
    view.update(cx, |view, cx| {
        let previous = view.folds.latest.unwrap();
        view.streamed.text = " \n\t".into();
        view.replayed = false;
        let event = serde_json::from_value(json!({"seq":view.transcript.state.last_seq + 1,"time":"2026-10-25T15:00:00Z","type":"live","live":{}})).unwrap();
        view.apply(vec![Followed::Signal(ev_client::Signal::Event(Box::new(event)))], cx);
        assert!(!view.rows.iter().any(|row| matches!(row.0, rows::Row::Stream(..))));
        assert_eq!(view.folds.latest, Some(previous));
        assert!(view.folds.text_full(previous));
    });
}
