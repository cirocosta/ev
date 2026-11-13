use super::*;
use ev_gui::{AppContext as _, Context, Render, TestAppContext};
use ev_protocol::{ToolCall, ToolCallItem};

struct Note {
    session: Entity<SessionView>,
    item: Item,
    width: f32,
}

impl Render for Note {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.clone();
        div()
            .w(px(self.width))
            .child(session.update(cx, |view, cx| {
                view.item_card(0, Key::top(0, 0), Some(&self.item), &session, cx)
            }))
    }
}

/// a disclosure redraws only the transcript pane, which this note is drawn
/// outside of, so each step draws again.
#[ev_gui::test]
fn note_disclosure_toggles_message_without_duplicate_tool_row(cx: &mut TestAppContext) {
    let session = cx.new(|cx| crate::session::closed_view("local", "owner", cx));
    let (_, cx) = cx.add_window_view(|_, _| Note {
        session: session.clone(),
        width: 600.,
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
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("peer-sent-body").is_none());
    let row = cx.debug_bounds("peer-sent-row").unwrap();
    cx.simulate_click(row.center(), ev_gui::Modifiers::default());
    cx.redraw();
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
    cx.redraw();
    assert!(navigated.get());
    assert!(session.read_with(cx, |view, _| view.folds.full.contains(&Key::top(0, 0))));
    let row = cx.debug_bounds("peer-sent-row").unwrap();
    cx.simulate_click(row.center(), ev_gui::Modifiers::default());
    cx.redraw();
    assert!(cx.debug_bounds("peer-sent-body").is_none());
    cx.update(|window, _| {
        window.blur();
        window.focus_next();
    });
    crate::cards::press(cx, "enter");
    cx.redraw();
    assert!(cx.debug_bounds("peer-sent-body").is_some());
    crate::cards::press(cx, "space");
    cx.redraw();
    assert!(cx.debug_bounds("peer-sent-body").is_none());
}

#[ev_gui::test]
fn a_received_note_renders_and_links_its_sender(cx: &mut TestAppContext) {
    let session = cx.new(|cx| crate::session::closed_view("local", "owner", cx));
    let sender = "b".repeat(32);
    let item = Item::Note(ev_protocol::Note::PeerMail {
        time: chrono::Utc::now().fixed_offset(),
        mail: Box::new(ev_protocol::peer::Mail {
            id: "mail".into(),
            key: "key".into(),
            from: ev_protocol::peer::PeerAddress {
                machine: "remote".into(),
                session: sender.clone(),
            },
            to: ev_protocol::peer::PeerAddress {
                session: "owner".into(),
                ..Default::default()
            },
            text: "The build finished.".into(),
            evidence: Vec::new(),
        }),
        delivered: true,
    });
    let (_, cx) = cx.add_window_view(|_, _| Note {
        session: session.clone(),
        item,
        width: 360.,
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("peer-mail-note").is_some(),
        "the note renders"
    );
    let link = cx
        .debug_bounds("activity-child-name")
        .expect("the sender is a session link");
    let card = cx.debug_bounds("peer-mail-note").unwrap();
    assert!(card.size.width <= px(324.), "the card fits its feed");
    let status = cx.debug_bounds("peer-mail-status").unwrap();
    for bounds in [link, status] {
        assert!(
            bounds.left() >= card.left() && bounds.right() <= card.right(),
            "the header stays visible"
        );
        assert!(
            bounds.top() >= card.top() && bounds.bottom() <= card.bottom(),
            "the header fits vertically"
        );
    }
    let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let events = opened.clone();
    let _subscription = cx.update(|_, cx| {
        cx.subscribe(&session, move |_, event: &super::super::OpenSession, _| {
            events
                .borrow_mut()
                .push((event.machine.clone(), event.session.clone()));
        })
    });
    cx.simulate_click(link.center(), ev_gui::Modifiers::default());
    assert_eq!(
        opened.borrow().as_slice(),
        &[("remote".to_string(), sender)],
        "a note's sender opens on its own machine"
    );
}
