use super::*;
use ev_gui::{AppContext as _, Context, Render, TestAppContext};
use std::cell::RefCell;

struct Provenance {
    session: Entity<SessionView>,
    note: ev_protocol::Note,
}

impl Render for Provenance {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(360.))
            .p_2()
            .child(
                self.session
                    .read(cx)
                    .note_card(Key::top(0, 0), &self.note, &self.session),
            )
    }
}

#[ev_gui::test]
fn provenance_link_is_bounded_and_opens_the_exact_origin_on_click_and_key_release(
    cx: &mut TestAppContext,
) {
    let session = cx.new(|cx| {
        let (_, rx) = async_channel::unbounded();
        SessionView::with_feed(
            "mac".into(),
            "fork".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    let opened = Rc::new(RefCell::new(Vec::new()));
    let received = opened.clone();
    session.update(cx, |_, cx| {
        cx.subscribe(&session, move |_, _, event: &crate::session::OpenAt, _| {
            received.borrow_mut().push((
                event.session.machine.clone(),
                event.session.session.clone(),
                event.seq,
            ));
        })
        .detach();
    });
    let (_, cx) = cx.add_window_view(|_, _| Provenance {
        session,
        note: ev_protocol::Note::ForkOrigin {
            time: ev_protocol::Time::default(),
            origin: ev_protocol::ForkOrigin {
                session: "origin".into(),
                seq: 123,
                title: "Long origin title ".repeat(30),
                fork_title: "Fork".into(),
            },
        },
    });
    cx.run_until_parked();
    let bounds = cx.debug_bounds("fork-provenance-link").unwrap();
    assert!(bounds.size.width <= px(344.));
    cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
    assert_eq!(&*opened.borrow(), &[("mac".into(), "origin".into(), 123)]);
    cx.simulate_keystrokes("enter");
    assert_eq!(opened.borrow().len(), 1);
    cx.simulate_event(ev_gui::KeyUpEvent {
        keystroke: ev_gui::Keystroke::parse("enter").unwrap(),
    });
    assert_eq!(opened.borrow().len(), 2);
    cx.simulate_keystrokes("space");
    cx.simulate_event(ev_gui::KeyUpEvent {
        keystroke: ev_gui::Keystroke::parse("space").unwrap(),
    });
    assert_eq!(opened.borrow().len(), 3);
}
