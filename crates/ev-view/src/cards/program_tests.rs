//! Production feed layout and source/value replacement, not a mock card.

use super::*;
use ev_gui::{Context, Render, TestAppContext, VisualTestContext, Window};

struct Conversation(Entity<SessionView>);
impl Render for Conversation {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

fn conversation(cx: &mut TestAppContext) -> (Entity<SessionView>, String, String) {
    cx.update(|cx| {
        let mut panes = crate::layout::Panes::default();
        panes.inspector_open = false;
        cx.set_global(panes);
    });
    let (tx, rx) = async_channel::unbounded();
    let view = cx.new(|cx| {
        SessionView::with_feed(
            "test".into(),
            "program-tests".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    let events: Vec<ev_protocol::Event> = include_str!("../terminal_demo/programs.jsonl")
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let source = events[4].message.as_ref().unwrap().tool_calls[0].arguments["source"]
        .as_str()
        .unwrap()
        .to_string();
    let value = events[5].message.as_ref().unwrap().text.clone();
    for event in events {
        tx.try_send(crate::feed::Followed::Signal(ev_client::Signal::Event(
            Box::new(event),
        )))
        .unwrap();
    }
    cx.run_until_parked();
    view.update(cx, |v, cx| v.toggle_turn(0, cx));
    (view, source, value)
}

fn settle(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx.debug_bounds(selector).expect(selector);
    cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
    settle(cx);
}

fn key(cx: &mut VisualTestContext, key: &str) {
    cx.simulate_keystrokes(key);
    cx.simulate_event(ev_gui::KeyUpEvent {
        keystroke: ev_gui::Keystroke::parse(key).unwrap(),
    });
    settle(cx);
}

#[ev_gui::test]
fn program_rows_stay_one_line_and_keep_status_at_narrow_and_wide_widths(cx: &mut TestAppContext) {
    for width in [360., 900.] {
        let (view, _, _) = conversation(cx);
        let (_, cx) = cx.add_window_view(|_, _| Conversation(view));
        cx.simulate_resize(ev_gui::size(px(width), px(1600.)));
        settle(cx);
        for selector in [
            "activity-tool-0-2",
            "activity-tool-0-3",
            "activity-tool-0-4",
        ] {
            let bounds = cx.debug_bounds(selector).expect("program row");
            assert_eq!(bounds.size.height, px(24.));
            assert!(bounds.right() <= px(width));
        }
        let timing = cx
            .debug_bounds("activity-timing")
            .expect("completed program duration");
        let row = cx.debug_bounds("activity-tool-0-2").unwrap();
        assert!(timing.left() >= row.left() && timing.right() <= row.right());
        assert!(cx.debug_bounds("program-source-body").is_none());
        assert!(cx.debug_bounds("program-value-body").is_none());
    }
}

#[ev_gui::test]
fn program_source_and_value_replace_one_body_and_copy_exact_originals(cx: &mut TestAppContext) {
    let (view, source, value) = conversation(cx);
    let (_, cx) = cx.add_window_view(|_, _| Conversation(view));
    cx.simulate_resize(ev_gui::size(px(900.), px(1800.)));
    settle(cx);
    click(cx, "program-open-source-0-2");
    assert!(cx.debug_bounds("program-source-body").is_some());
    assert!(cx.debug_bounds("program-value-body").is_none());
    let folded = cx.debug_bounds("activity-tool-0-3").unwrap().top();
    click(cx, "program-source-mode");
    assert_eq!(
        cx.debug_bounds("activity-tool-0-3").unwrap().top(),
        folded,
        "selection is idempotent"
    );
    click(cx, "program-copy");
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()),
        Some(source)
    );
    click(cx, "program-full-source");
    assert!(cx.debug_bounds("activity-tool-0-3").unwrap().top() > folded);
    key(cx, "enter");
    assert_eq!(
        cx.debug_bounds("activity-tool-0-3").unwrap().top(),
        folded,
        "Full source activation must toggle only once across key down and up"
    );
    key(cx, "space");
    assert!(cx.debug_bounds("activity-tool-0-3").unwrap().top() > folded);
    key(cx, "space");
    assert_eq!(cx.debug_bounds("activity-tool-0-3").unwrap().top(), folded);
    click(cx, "program-value-mode");
    assert!(cx.debug_bounds("program-value-body").is_some());
    click(cx, "program-copy");
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()), Some(value));
}

#[ev_gui::test]
fn program_mode_controls_support_tab_and_key_up_without_double_activation(cx: &mut TestAppContext) {
    let (view, _, _) = conversation(cx);
    let (_, cx) = cx.add_window_view(|_, _| Conversation(view));
    cx.simulate_resize(ev_gui::size(px(900.), px(1800.)));
    settle(cx);
    click(cx, "program-open-source-0-2");
    key(cx, "enter");
    assert!(cx.debug_bounds("program-source-body").is_some());
    click(cx, "program-source-mode");
    let source_top = cx.debug_bounds("activity-tool-0-3").unwrap().top();
    key(cx, "tab");
    key(cx, "space");
    assert!(cx.debug_bounds("program-value-body").is_some());
    assert_ne!(
        cx.debug_bounds("activity-tool-0-3").unwrap().top(),
        source_top
    );
    key(cx, "shift-tab");
    key(cx, "enter");
    assert_eq!(
        cx.debug_bounds("activity-tool-0-3").unwrap().top(),
        source_top
    );
    click(cx, "activity-tool-0-2");
    assert!(cx.debug_bounds("activity-tool-0-3").unwrap().top() < source_top);
    click(cx, "activity-tool-0-2");
    assert_eq!(
        cx.debug_bounds("activity-tool-0-3").unwrap().top(),
        source_top
    );
}

#[ev_gui::test]
fn program_source_controls_fit_narrow_inspection_body(cx: &mut TestAppContext) {
    let (view, _, _) = conversation(cx);
    let (_, cx) = cx.add_window_view(|_, _| Conversation(view));
    cx.simulate_resize(ev_gui::size(px(360.), px(1800.)));
    settle(cx);
    click(cx, "program-open-source-0-2");
    let body = cx.debug_bounds("program-source-body").unwrap();
    for selector in [
        "program-source-mode",
        "program-value-mode",
        "program-full-source",
        "program-copy",
    ] {
        let bounds = cx.debug_bounds(selector).unwrap();
        assert!(bounds.left() >= body.left(), "{selector}");
        assert!(
            bounds.right() <= body.right(),
            "{selector} exceeds body: {bounds:?} vs {body:?}"
        );
    }
    let next = cx.debug_bounds("activity-tool-0-3").unwrap();
    assert!(next.top() >= body.bottom());
}
