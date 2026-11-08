use super::*;
use ev_gui::{AppContext as _, Context, Render, TestAppContext};
use ev_protocol::Transcript;

struct Rows(Entity<SessionView>);

impl Render for Rows {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.0.update(cx, |session, cx| {
            div()
                .flex()
                .flex_col()
                .pt_8()
                .children((0..session.rows.len()).map(|ix| session.render_row(ix, &self.0, cx)))
        })
    }
}

#[ev_gui::test]
fn copy_buttons_read_the_message_on_click(cx: &mut TestAppContext) {
    let answer = "  an answer keeps its space\n";
    let events = crate::session::fixture::answer_session(1, answer);
    let session = cx.new(|cx| {
        let mut session = crate::session::closed_view("test", "test", cx);
        session.transcript = Transcript::from_events(&events);
        let Entry::Turn(turn) = session.transcript.entries.last_mut().unwrap() else {
            panic!("turn")
        };
        let Item::User { text, .. } = &mut turn.items[0] else {
            panic!("user")
        };
        *text = "\n  Run `git ci`;\n".into();
        turn.items
            .push(Item::Note(ev_protocol::Note::ModeTransition {
                time: ev_protocol::Time::default(),
                transition: ev_protocol::ModeTransition::GoalVerified,
            }));
        session.folds.open.extend(session.turn_entries());
        session.relayout(true);
        session
    });
    let (_, cx) = cx.add_window_view(|_, _| Rows(session.clone()));
    let clipboard =
        |cx: &mut ev_gui::VisualTestContext| cx.read_from_clipboard().and_then(|item| item.text());
    let click = |cx: &mut ev_gui::VisualTestContext, selector: &'static str| {
        cx.update(|window, cx| window.draw(cx).clear());
        let copy = cx.debug_bounds(selector).expect(selector);
        cx.simulate_click(copy.center(), ev_gui::Modifiers::default());
    };
    click(cx, "user-copy");
    assert_eq!(clipboard(cx).as_deref(), Some("Run `git ci`;"));
    click(cx, "assistant-copy");
    assert_eq!(clipboard(cx).as_deref(), Some(answer));

    // a child's key reads the child's transcript, and a gone child's nothing.
    let key = session.update(cx, |session, cx| {
        let mut child = crate::subagent::Child::new("remote".into(), "child".into());
        child.transcript = Transcript::from_events(&events);
        session.children.insert((2, 3), child);
        let entry = session.transcript.entries.len() - 1;
        session.copy_message(Key::child((2, 3), entry, 0), cx);
        Key::child((4, 5), entry, 0)
    });
    assert_eq!(clipboard(cx).as_deref(), Some("Explain it."));
    session.update(cx, |session, cx| session.copy_message(key, cx));
    assert_eq!(clipboard(cx).as_deref(), Some("Explain it."));

    // a streaming answer copies what has arrived by the click.
    session.update(cx, |session, _| {
        session.transcript = Transcript::from_events(&events[..4]);
        session.streamed.text = "so far".into();
        session
            .folds
            .full
            .insert(crate::session::rows::stream_key(&session.transcript).unwrap());
        session.relayout(true);
        session.restream();
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let copy = cx.debug_bounds("assistant-copy").unwrap();
    session.update(cx, |session, _| session.streamed.text.push_str(" and more"));
    cx.simulate_click(copy.center(), ev_gui::Modifiers::default());
    assert_eq!(clipboard(cx).as_deref(), Some("so far and more"));

    // landed before the next draw: the click leaves the clipboard alone.
    session.update(cx, |session, _| session.streamed.text.clear());
    cx.simulate_click(copy.center(), ev_gui::Modifiers::default());
    assert_eq!(clipboard(cx).as_deref(), Some("so far and more"));
}
