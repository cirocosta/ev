use super::*;

struct ChangesSession(Entity<SessionView>);

impl Render for ChangesSession {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

#[gpui::test]
fn changes_uses_the_full_body_and_preserves_the_conversation_draft(cx: &mut gpui::TestAppContext) {
    let view = cx.new(|cx| {
        let (_tx, rx) = async_channel::unbounded();
        let client = Client::new(
            ev_client::Endpoint::Socket("/nonexistent/changes-test.sock".into()),
            "test",
        );
        let mut view = SessionView::with_feed(
            "machine".into(),
            "session".into(),
            client,
            crate::subagent::Clients::default(),
            rx,
            cx,
        );
        view.editor
            .update(cx, |e, cx| e.set_text("keep this draft", cx));
        view.changing.open = true;
        view
    });
    let (_, cx) = cx.add_window_view(|_, _| ChangesSession(view.clone()));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    assert!(cx.debug_bounds("session-composer").is_none());
    let body = cx.debug_bounds("session-body").unwrap();
    let changes = cx.debug_bounds("session-changes").unwrap();
    assert_eq!(changes.origin.y, body.origin.y + px(1.));
    assert_eq!(changes.bottom(), body.bottom());
    assert_eq!(changes.size.width, body.size.width);
    view.update(cx, |v, cx| {
        for (queue, take) in [(false, false), (true, false), (false, true)] {
            v.send(queue, take, cx);
        }
        assert_eq!(v.sending, [] as [ev_protocol::Input; 0]);
        assert_eq!(v.editor.read(cx).text(), "keep this draft");
    });
    // dictation would type into the hidden box, out of sight.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.start_dictation_with(window, cx, || unreachable!("dictation behind Changes"));
            assert!(v.dictation.is_none());
        });
    });
    cx.update(|window, cx| view.update(cx, |v, cx| v.toggle_changes(window, cx)));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    assert!(cx.debug_bounds("session-composer").is_some());
    view.read_with(cx, |v, cx| {
        assert!(!v.changing.open);
        assert_eq!(v.editor.read(cx).text(), "keep this draft");
    });
    cx.update(|window, cx| {
        view.read_with(cx, |v, cx| assert!(v.box_focused(window, cx)));
    });
    cx.update(|window, cx| view.update(cx, |v, cx| v.toggle_changes(window, cx)));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    // bounds prove the current layout; gpui retains old debug selectors.
    assert_eq!(cx.debug_bounds("session-changes").unwrap(), changes);
}

#[gpui::test]
fn escape_closes_overlays_before_it_stops_a_turn(cx: &mut gpui::TestAppContext) {
    let view = cx.new(|cx| {
        let (_tx, rx) = async_channel::unbounded();
        let client = Client::new(
            ev_client::Endpoint::Socket("/nonexistent/overlay-test.sock".into()),
            "test",
        );
        SessionView::with_feed(
            "machine".into(),
            "session".into(),
            client,
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    view.update(cx, |v, cx| {
        v.strip.open = true;
        v.changing.open = true;
        assert!(v.close_overlay(cx));
        assert!(!v.strip.open && v.changing.open, "the timeline is on top");
        assert!(v.close_overlay(cx));
        assert!(!v.changing.open);
        assert!(!v.close_overlay(cx), "nothing left to close");
    });
}

#[gpui::test]
fn slash_commands_open_changes_and_refuse_an_empty_fork(cx: &mut gpui::TestAppContext) {
    let view = cx.new(|cx| {
        let (_tx, rx) = async_channel::unbounded();
        let client = Client::new(
            ev_client::Endpoint::Socket("/nonexistent/slash-test.sock".into()),
            "test",
        );
        SessionView::with_feed(
            "machine".into(),
            "session".into(),
            client,
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    view.update(cx, |v, cx| {
        v.command(crate::commands::Command::Changes, None, cx);
        assert!(v.changing.open && v.changing.focus_pending);
        v.command(crate::commands::Command::Changes, None, cx);
        assert!(!v.changing.open);
        v.command(crate::commands::Command::Fork, None, cx);
        assert_eq!(v.notice.as_deref(), Some("Nothing to fork from yet"));
        v.command(crate::commands::Command::Rename, None, cx);
        // before the log replays, the editor opens once it has.
        assert!(v.naming.is_some() || v.pending_naming.is_some());
    });
}

#[gpui::test]
fn btw_requires_recorded_boundary_without_sending(cx: &mut gpui::TestAppContext) {
    let view = cx.new(|cx| {
        let (_tx, rx) = async_channel::unbounded();
        let client = Client::new(
            ev_client::Endpoint::Socket("/nonexistent/btw-test.sock".into()),
            "test",
        );
        SessionView::with_feed(
            "machine".into(),
            "session".into(),
            client,
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    view.update(cx, |v, cx| {
        v.command(crate::commands::Command::Btw, Some("why?".into()), cx);
        assert!(v.aside.is_none());
        assert_eq!(
            v.notice.as_deref(),
            Some("Send a message before opening a recorded aside.")
        );
        assert!(
            v.sending.is_empty(),
            "a side question never steers the task"
        );
    });
    cx.run_until_parked();
}
