//! Layout and interaction regressions against production browser cards.

use super::*;
use gpui::{Context, Render, TestAppContext, VisualTestContext, Window};
use serde_json::json;
use std::fmt::Write as _;

fn key() -> Key {
    Key {
        call: None,
        entry: 0,
        item: 0,
    }
}

fn session(cx: &mut TestAppContext) -> Entity<SessionView> {
    let (_tx, rx) = async_channel::unbounded();
    cx.new(|cx| {
        SessionView::with_feed(
            "test".into(),
            "browser-tests".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    })
}

fn snapshot(long: bool) -> tools::BrowserSnapshot {
    let suffix = if long {
        "-unbroken".repeat(70)
    } else {
        String::new()
    };
    tools::BrowserSnapshot {
        url: format!("https://example.com/{suffix}"),
        title: format!("Example page{suffix}"),
        nodes: vec![
            tools::BrowserNode {
                role: "textbox".into(),
                name: Some(format!("Search{suffix}")),
                value: Some(format!("needle{suffix}")),
                reference: Some("e12".into()),
            },
            tools::BrowserNode {
                role: "button".into(),
                name: Some("Submit".into()),
                value: None,
                reference: Some("e13".into()),
            },
        ],
        notice: Some("Observation truncated; scope the next snapshot".into()),
        hidden: 17,
    }
}

struct Browser {
    view: Entity<SessionView>,
    width: f32,
    long: bool,
}

impl Render for Browser {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(self.width))
            .text_size(px(theme::SMALL))
            .debug_selector(|| "browser-test-host".into())
            .child(body(key(), &snapshot(self.long), false, &self.view))
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear());
}

#[gpui::test]
fn browser_long_fields_stay_inside_the_card_at_narrow_and_wide_widths(cx: &mut TestAppContext) {
    let view = session(cx);
    for width in [360., 720.] {
        let (_, cx) = cx.add_window_view(|_, _| Browser {
            view: view.clone(),
            width,
            long: true,
        });
        cx.simulate_resize(gpui::size(px(800.), px(6000.)));
        draw(cx);
        let host = cx.debug_bounds("browser-test-host").unwrap();
        assert_eq!(host.size.width, px(width));
        for selector in [
            "browser-result",
            "browser-title",
            "browser-url",
            "browser-node-0",
            "browser-role-0",
            "browser-name-0",
            "browser-value-0",
            "browser-ref-0",
            "browser-node-1",
            "browser-notice",
            "browser-hidden",
            "browser-raw",
        ] {
            let bounds = cx.debug_bounds(selector).expect(selector);
            assert!(
                bounds.size.width > px(0.),
                "{selector} retains room at {width}"
            );
            assert!(
                bounds.left() >= host.left(),
                "{selector} starts within {width}"
            );
            assert!(
                bounds.right() <= host.right() + px(1.),
                "{selector} fits at {width}: {bounds:?}"
            );
        }
        let first = cx.debug_bounds("browser-node-0").unwrap();
        let second = cx.debug_bounds("browser-node-1").unwrap();
        assert!(
            second.top() >= first.bottom(),
            "wrapped rows must not overlap"
        );
    }
}

#[gpui::test]
fn browser_fields_copy_independently_and_keep_selection_across_redraws(cx: &mut TestAppContext) {
    let view = session(cx);
    let (_, cx) = cx.add_window_view(|_, _| Browser {
        view,
        width: 720.,
        long: false,
    });
    draw(cx);
    for (selector, expected) in [
        ("browser-name-0", "Search"),
        ("browser-url", "https://example.com/"),
        ("browser-ref-0", "ref=e12"),
        ("browser-name-1", "Submit"),
        ("browser-value-0", "needle"),
        ("browser-name-0", "Search"),
    ] {
        let bounds = cx.debug_bounds(selector).expect(selector);
        let from = gpui::point(bounds.left(), bounds.center().y);
        let to = gpui::point(bounds.right(), bounds.center().y);
        cx.simulate_mouse_down(from, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_move(to, Some(MouseButton::Left), gpui::Modifiers::default());
        cx.simulate_mouse_up(to, MouseButton::Left, gpui::Modifiers::default());
        draw(cx);
        draw(cx);
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some(expected.into()),
            "{selector}"
        );
    }
}

struct Conversation(Entity<SessionView>);
impl Render for Conversation {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

fn event(
    tx: &async_channel::Sender<crate::feed::Followed>,
    seq: u64,
    mut value: serde_json::Value,
) {
    value["seq"] = seq.into();
    value["time"] = "2026-10-18T12:00:00Z".into();
    tx.try_send(crate::feed::Followed::Signal(ev_client::Signal::Event(
        Box::new(serde_json::from_value(value).unwrap()),
    )))
    .unwrap();
}

fn settle(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    draw(cx);
    cx.run_until_parked();
    draw(cx);
}

fn browser_conversation(cx: &mut TestAppContext) -> (Entity<SessionView>, String) {
    cx.update(|cx| {
        let mut panes = crate::layout::Panes::default();
        panes.inspector_open = false;
        cx.set_global(panes);
    });
    let (tx, rx) = async_channel::unbounded();
    let view = cx.new(|cx| {
        SessionView::with_feed(
            "test".into(),
            "browser-tests".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    let raw = format!(
        "Page: https://example.com/\n- RootWebArea \"Example\"\n{}",
        (0..70).fold(String::new(), |mut rows, i| {
            writeln!(rows, "- button \"Button {i}\" [ref=e{i}]").unwrap();
            rows
        })
    );
    event(
        &tx,
        1,
        json!({"type":"session","session":{"id":"browser-tests","cwd":"/work"}}),
    );
    event(
        &tx,
        2,
        json!({"type":"turn.start","turn_start":{"id":"turn"}}),
    );
    event(
        &tx,
        3,
        json!({"type":"message","message":{"role":"assistant","tool_calls":[
            {"id":"first","name":"browser","arguments":{"action":"snapshot"}},
            {"id":"second","name":"shell","arguments":{"command":"echo sentinel"}}
        ]}}),
    );
    event(
        &tx,
        4,
        json!({"type":"message","message":{"role":"tool","tool_call_id":"first","text":raw}}),
    );
    event(
        &tx,
        5,
        json!({"type":"message","message":{"role":"tool","tool_call_id":"second","text":"sentinel"}}),
    );
    event(
        &tx,
        6,
        json!({"type":"turn.end","turn_end":{"id":"turn","status":"done"}}),
    );
    event(&tx, 7, json!({"type":"live","live":{}}));
    cx.run_until_parked();
    view.update(cx, |v, cx| {
        v.toggle_turn(0, cx);
        v.toggle_turn(0, cx);
        v.toggle_run(key(), cx);
        v.toggle(key(), cx);
    });
    (view, raw)
}

#[gpui::test]
fn browser_raw_disclosure_keeps_keyboard_focus_and_does_not_expand_all_output(
    cx: &mut TestAppContext,
) {
    let (view, raw) = browser_conversation(cx);
    let (_, cx) = cx.add_window_view(|_, _| Conversation(view.clone()));
    cx.simulate_resize(gpui::size(px(720.), px(12000.)));
    settle(cx);
    let copy = cx.debug_bounds("browser-copy-original").unwrap();
    cx.simulate_click(copy.center(), gpui::Modifiers::default());
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some(raw)
    );
    let folded = cx.debug_bounds("activity-tool-0-1").unwrap().top();
    let disclosure = cx.debug_bounds("browser-raw").unwrap();
    cx.simulate_click(disclosure.center(), gpui::Modifiers::default());
    settle(cx);
    let opened = cx.debug_bounds("activity-tool-0-1").unwrap().top();
    assert!(
        opened > folded + px(50.),
        "raw click must open original output"
    );
    assert!(
        cx.debug_bounds("browser-title").is_some(),
        "raw must not fold the outer call"
    );
    view.update(cx, |_, cx| cx.notify());
    settle(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(
        cx.debug_bounds("activity-tool-0-1").unwrap().top(),
        folded,
        "Enter folds raw on the still-focused disclosure"
    );
    cx.simulate_keystrokes("space");
    settle(cx);
    assert_eq!(
        cx.debug_bounds("activity-tool-0-1").unwrap().top(),
        opened,
        "Space reopens raw without losing focus"
    );
    view.update(cx, |v, cx| v.toggle_full(key(), cx));
    settle(cx);
    assert!(
        cx.debug_bounds("activity-tool-0-1").unwrap().top() > opened + px(100.),
        "raw disclosure must preserve the normal output cap until full is explicitly opened"
    );
}
