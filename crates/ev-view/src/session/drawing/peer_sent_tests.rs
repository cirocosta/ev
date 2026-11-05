use super::*;
use ev_gui::{AppContext as _, Context, Render, Subscription, TestAppContext};
use ev_protocol::{ToolCall, ToolCallItem};

struct Note {
    session: Entity<SessionView>,
    item: Item,
    _observe: Subscription,
}

impl Render for Note {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.clone();
        session.update(cx, |view, cx| {
            view.item_card(0, Key::top(0, 0), Some(&self.item), &session, cx)
        })
    }
}

#[ev_gui::test]
fn note_disclosure_toggles_message_without_duplicate_tool_row(cx: &mut TestAppContext) {
    let session = cx.new(|cx| crate::session::closed_view("local", "owner", cx));
    let (_, cx) = cx.add_window_view(|_, cx| Note {
        session: session.clone(),
        item: Item::Tool(ToolCallItem {
            time: chrono::Utc::now().fixed_offset(),
            call: ToolCall {
                id: "note".into(),
                name: "session_send".into(),
                arguments: serde_json::json!({
                    "recipients": [{"session": "a".repeat(32)}],
                    "text": "Please review this change. ".repeat(40),
                }),
            },
            result: None,
            child: None,
        }),
        _observe: cx.observe(&session, |_, _, cx| cx.notify()),
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("peer-sent-body").is_none());
    let row = cx.debug_bounds("peer-sent-row").unwrap();
    cx.simulate_click(row.center(), ev_gui::Modifiers::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("peer-sent-body").is_some());
    assert!(cx.debug_bounds("activity-tool-0-0").is_none());
    let link = cx.debug_bounds("activity-child-name").unwrap();
    let navigated = std::rc::Rc::new(std::cell::Cell::new(false));
    let event = navigated.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&session, move |_, _: &super::super::OpenSession, _| {
            event.set(true);
        })
    });
    cx.simulate_click(link.center(), ev_gui::Modifiers::default());
    cx.run_until_parked();
    assert!(navigated.get());
    assert!(session.read_with(cx, |view, _| view.folds.full.contains(&Key::top(0, 0))));
    let row = cx.debug_bounds("peer-sent-row").unwrap();
    cx.simulate_click(row.center(), ev_gui::Modifiers::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("peer-sent-body").is_none());
    cx.update(|window, _| {
        window.blur();
        window.focus_next();
    });
    crate::cards::press(cx, "enter");
    cx.run_until_parked();
    assert!(cx.debug_bounds("peer-sent-body").is_some());
    crate::cards::press(cx, "space");
    cx.run_until_parked();
    assert!(cx.debug_bounds("peer-sent-body").is_none());
}
