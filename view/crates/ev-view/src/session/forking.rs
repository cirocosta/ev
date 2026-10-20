//! Independent continuations at persisted message boundaries.

use super::{Key, NewSession, OpenSession, SessionView};
use crate::{
    cards,
    icons::{self, Icon},
    theme,
};
use ev_protocol::{Entry, Item};
use gpui::{AnyElement, Context, Entity, IntoElement, ParentElement, Styled, div, prelude::*, px};

#[derive(Default)]
pub(super) struct Forking {
    targets: std::collections::HashMap<u64, String>,
    pending: Option<u64>,
    hovered: Option<Key>,
}

impl SessionView {
    #[cfg(test)]
    pub(crate) fn set_fork_client(&mut self, client: ev_client::Client) {
        self.client = client;
    }

    /// Keeps in-flight ownership and ambiguous retry identities alive.
    pub(crate) fn has_fork_work(&self) -> bool {
        self.forking.pending.is_some() || !self.forking.targets.is_empty()
    }

    fn fork_seq(&self, key: Key) -> Option<u64> {
        if key.call.is_some() {
            return None;
        }
        let Entry::Turn(turn) = self.transcript.entries.get(key.entry)? else {
            return None;
        };
        match turn.items.get(key.item)? {
            Item::User { seq, .. } | Item::Assistant { seq, .. } if *seq != 0 => Some(*seq),
            _ => None,
        }
    }

    pub(super) fn fork_card(&self, key: Key, card: AnyElement, view: &Entity<Self>) -> AnyElement {
        if self.fork_seq(key).is_none() {
            return card;
        }
        let button = self.fork_button(key, view);
        div()
            .id(cards::hashed("fork-card", key))
            .on_hover(Self::fork_hover(key, view))
            .relative()
            .mt(px(-22.))
            .pt(px(22.))
            .group("message")
            .child(card)
            .children(button.map(|button| div().absolute().top_0().right(px(25.)).child(button)))
            .into_any_element()
    }

    pub(super) fn fork_button(&self, key: Key, view: &Entity<Self>) -> Option<AnyElement> {
        let seq = self.fork_seq(key)?;
        let pending = self.forking.pending == Some(seq);
        if !pending && self.forking.hovered != Some(key) {
            return None;
        }
        let view = view.clone();
        Some(cards::clickable(cards::hashed("fork", key))
                .p_1().rounded_md()
                .hover(|b| b.opacity(1.).bg(theme::hover()))
                .tooltip(|_, cx| cx.new(|_| cards::Tip("Fork from here (includes this message). Files stay shared; continue manually in the new session.")).into())
                .on_click(move |_, _, cx| view.update(cx, |v, cx| v.fork_from(seq, cx)))
                .child(icons::icon(if pending { Icon::Loader } else { Icon::GitFork }, 13., theme::faint()))
                .into_any_element())
    }

    /// Share the message hover boundary with copy, including its control margin.
    pub(crate) fn fork_hover(
        key: Key,
        view: &Entity<Self>,
    ) -> impl Fn(&bool, &mut gpui::Window, &mut gpui::App) + use<> {
        let view = view.clone();
        move |on, _, cx| {
            view.update(cx, |v, cx| {
                let was = v.forking.hovered;
                if *on {
                    v.forking.hovered = Some(key);
                } else if was == Some(key) {
                    v.forking.hovered = None;
                }
                if was != v.forking.hovered {
                    cx.notify();
                }
            });
        }
    }

    pub(crate) fn fork_from(&mut self, seq: u64, cx: &mut Context<Self>) {
        if self.forking.pending.is_some() {
            return;
        }
        let target = self
            .forking
            .targets
            .entry(seq)
            .or_insert_with(ev_client::new_input_id)
            .clone();
        self.forking.pending = Some(seq);
        self.notice = None;
        let (client, source) = (self.client.clone(), self.id.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move {
                let info = client.info()?;
                if !info.capabilities.iter().any(|c| c == "session-fork") {
                    return Err(ev_client::Error::Invalid("Update ev on this machine to fork conversations".into()));
                }
                client.fork(&source, &target, seq)
            }).await;
            let _ = this.update(cx, |view, cx| {
                view.forking.pending = None;
                match result {
                    Ok(info) => {
                        view.forking.targets.remove(&seq);
                        cx.emit(NewSession(OpenSession { machine: view.machine.clone(), session: info.id }));
                    }
                    Err(err) => view.notice = Some(format!("Could not fork conversation: {err}. Click Fork from here again to retry; the original is unchanged.")),
                }
                cx.emit(super::ForkSettled(view.notice.clone()));
                cx.notify();
            });
        }).detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_client::{Client, Endpoint};
    use gpui::{Entity, TestAppContext};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::time::Duration;
    fn view(cx: &mut TestAppContext, client: Client) -> Entity<SessionView> {
        cx.new(|cx| {
            let (_tx, rx) = async_channel::unbounded();
            let mut view = SessionView::with_feed(
                "test".into(),
                "test".into(),
                crate::bench_client(),
                crate::subagent::Clients::default(),
                rx,
                cx,
            );
            view.client = client;
            view
        })
    }

    // bound missing-request failures instead of leaving worker.join() blocked.
    fn accept(listener: &std::net::TcpListener) -> Option<std::net::TcpStream> {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match listener.accept() {
                Ok((stream, _)) => return Some(stream),
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    if std::time::Instant::now() >= deadline {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(err) => panic!("accept: {err}"),
            }
        }
    }

    fn server(answers: Vec<(u16, String)>) -> (Client, std::thread::JoinHandle<Vec<String>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "viewer",
        );
        listener.set_nonblocking(true).unwrap();
        let worker = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for (status, body) in answers {
                let Some(mut stream) = accept(&listener) else {
                    return requests;
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                    request.push_str(&line);
                }
                let mut bytes = vec![0; length];
                reader.read_exact(&mut bytes).unwrap();
                request.push_str("\r\n");
                request.push_str(std::str::from_utf8(&bytes).unwrap());
                requests.push(request);
                if status == 0 {
                    continue;
                }
                write!(stream, "HTTP/1.1 {status} Result\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
            requests
        });
        (client, worker)
    }

    struct HoverCard {
        session: Entity<SessionView>,
    }

    impl gpui::Render for HoverCard {
        fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
            let key = Key::top(0, 2);
            let button = self.session.read(cx).fork_button(key, &self.session);
            div().pt(px(40.)).child(
                cards::assistant_body(0, "answer", div().h(px(40.)).into_any_element(), false)
                    .id("hover-card")
                    .on_hover(SessionView::fork_hover(key, &self.session))
                    .children(
                        button.map(|button| div().absolute().top_0().right(px(25.)).child(button)),
                    ),
            )
        }
    }

    #[gpui::test]
    fn assistant_control_margin_keeps_fork_hovered(cx: &mut TestAppContext) {
        let session = view(cx, crate::bench_client());
        session.update(cx, |v, _| {
            v.transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(1, 1));
        });
        let (_, cx) = cx.add_window_view(|_, cx| {
            cx.observe(&session, |_, _, cx| cx.notify()).detach();
            HoverCard {
                session: session.clone(),
            }
        });
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_mouse_move(
            gpui::point(px(100.), px(50.)),
            None,
            gpui::Modifiers::default(),
        );
        cx.update(|window, cx| window.draw(cx).clear());
        session.read_with(cx, |v, _| {
            assert_eq!(v.forking.hovered, Some(Key::top(0, 2)));
        });
        // the copy/fork controls occupy the 22 pixels above the body.
        cx.simulate_mouse_move(
            gpui::point(px(100.), px(28.)),
            None,
            gpui::Modifiers::default(),
        );
        session.read_with(cx, |v, _| {
            assert_eq!(v.forking.hovered, Some(Key::top(0, 2)));
        });
        cx.simulate_mouse_move(
            gpui::point(px(100.), px(5.)),
            None,
            gpui::Modifiers::default(),
        );
        session.read_with(cx, |v, _| assert_eq!(v.forking.hovered, None));
    }

    struct UserHoverCard {
        session: Entity<SessionView>,
        text: &'static str,
    }

    impl gpui::Render for UserHoverCard {
        fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
            let key = Key::top(0, 0);
            let fork = self
                .session
                .read(cx)
                .fork_button(key, &self.session)
                .map(|button| {
                    div()
                        .debug_selector(|| "user-fork".into())
                        .child(button)
                        .into_any_element()
                });
            let attachment = ev_protocol::Attachment {
                reference: "image".into(),
                name: "image.png".into(),
                mime: "image/png".into(),
                size: 1,
                width: 160,
                height: 160,
            };
            div().w(px(400.)).child(cards::user(
                0,
                key,
                self.text,
                &[(&attachment, None)],
                fork,
                false,
                &self.session,
            ))
        }
    }

    fn user_attachment_hover(cx: &mut TestAppContext, text: &'static str) {
        let session = view(cx, crate::bench_client());
        session.update(cx, |v, _| {
            v.transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(1, 1));
        });
        let (_, cx) = cx.add_window_view(|_, cx| {
            cx.observe(&session, |_, _, cx| cx.notify()).detach();
            UserHoverCard {
                session: session.clone(),
                text,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear());
        if !text.is_empty() {
            cx.simulate_mouse_move(
                gpui::point(px(10.), px(10.)),
                None,
                gpui::Modifiers::default(),
            );
            cx.update(|window, cx| window.draw(cx).clear());
            session.read_with(cx, |v, _| {
                assert_eq!(v.forking.hovered, Some(Key::top(0, 0)));
            });
        }
        // both layouts put this point inside the undecoded image thumbnail.
        cx.simulate_mouse_move(
            gpui::point(px(50.), px(80.)),
            None,
            gpui::Modifiers::default(),
        );
        cx.update(|window, cx| window.draw(cx).clear());
        session.read_with(cx, |v, _| {
            assert_eq!(v.forking.hovered, Some(Key::top(0, 0)));
        });
        let fork = cx
            .debug_bounds("user-fork")
            .expect("attachment hover reveals Fork");
        cx.simulate_mouse_move(fork.center(), None, gpui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        session.read_with(cx, |v, _| {
            assert_eq!(v.forking.hovered, Some(Key::top(0, 0)));
        });
        assert_eq!(
            cx.debug_bounds("user-fork"),
            Some(fork),
            "Fork must not move during pointer transfer"
        );
        cx.simulate_mouse_move(
            gpui::point(px(450.), px(250.)),
            None,
            gpui::Modifiers::default(),
        );
        cx.update(|window, cx| window.draw(cx).clear());
        session.read_with(cx, |v, _| assert_eq!(v.forking.hovered, None));
        session.read_with(cx, |v, _| {
            assert!(v.fork_button(Key::top(0, 0), &session).is_none());
        });
    }

    #[gpui::test]
    fn attachment_only_hover_reveals_fork(cx: &mut TestAppContext) {
        user_attachment_hover(cx, "");
    }

    #[gpui::test]
    fn text_to_attachment_to_fork_keeps_hover(cx: &mut TestAppContext) {
        user_attachment_hover(cx, "prompt");
    }

    #[test]
    fn controls_are_built_only_for_hovered_or_pending_recorded_messages() {
        let mut cx = TestAppContext::single();
        let view = view(&mut cx, crate::bench_client());
        view.update(&mut cx, |v, _| {
            v.transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(1, 1));
            let user = Key::top(0, 0);
            let answer = Key::top(0, 2);
            assert!(v.fork_button(user, &view).is_none());
            assert!(v.fork_button(answer, &view).is_none());
            v.forking.hovered = Some(user);
            assert!(v.fork_button(user, &view).is_some());
            assert!(v.fork_button(answer, &view).is_none());
            v.forking.pending = Some(7);
            assert!(v.fork_button(answer, &view).is_some());
            v.forking.hovered = None;
            assert!(v.fork_button(user, &view).is_none());
            assert!(v.fork_button(answer, &view).is_some());
            v.forking.hovered = Some(Key::child((0, 1), 0, 0));
            assert!(v.fork_button(Key::child((0, 1), 0, 0), &view).is_none());
            v.forking.pending = None;
            assert!(v.fork_button(answer, &view).is_none());
        });
    }

    #[test]
    fn exact_boundaries_exclude_children_and_unrecorded_items() {
        let mut cx = TestAppContext::single();
        let view = view(&mut cx, crate::bench_client());
        view.update(&mut cx, |v, _| {
            v.transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(1, 1));
            assert_eq!(v.fork_seq(Key::top(0, 0)), Some(4));
            assert_eq!(v.fork_seq(Key::top(0, 2)), Some(7));
            assert_eq!(
                v.fork_seq(Key::top(0, 1)),
                None,
                "tool call is not a message action"
            );
            assert_eq!(v.fork_seq(Key::child((0, 1), 0, 0)), None);
            let Entry::Turn(turn) = &mut v.transcript.entries[0] else {
                panic!("turn");
            };
            let Item::User { seq, .. } = &mut turn.items[0] else {
                panic!("user");
            };
            *seq = 0;
            assert_eq!(v.fork_seq(Key::top(0, 0)), None);
        });
    }

    #[test]
    fn failed_forks_keep_the_target_for_retry_and_suppress_duplicate_requests() {
        let mut cx = TestAppContext::single();
        let capabilities = r#"{"api":6,"capabilities":["session-fork"]}"#.to_string();
        let (client, worker) = server(vec![
            (200, capabilities.clone()),
            (
                502,
                r#"{"error":"connection lost","code":"network"}"#.into(),
            ),
            (200, capabilities),
            (
                200,
                r#"{"id":"forked","cwd":"/w","status":"idle","updated":"2026-10-18T10:00:00Z"}"#
                    .into(),
            ),
        ]);
        let view = view(&mut cx, client);
        let opened = cx.new(|cx| {
            cx.subscribe(
                &view,
                |opened: &mut Vec<OpenSession>, _, event: &NewSession, _| {
                    opened.push(event.0.clone());
                },
            )
            .detach();
            Vec::<OpenSession>::new()
        });

        view.update(&mut cx, |v, cx| {
            v.fork_from(123, cx);
            v.fork_from(124, cx);
            assert_eq!(v.forking.pending, Some(123));
        });
        cx.run_until_parked();
        let target = view.read_with(&cx, |v, _| {
            assert!(v.forking.pending.is_none());
            assert!(v.notice.as_ref().unwrap().contains("again to retry"));
            assert_eq!(v.forking.targets.len(), 1);
            v.forking.targets[&123].clone()
        });
        view.update(&mut cx, |v, cx| v.fork_from(123, cx));
        cx.run_until_parked();
        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 4);
        let body = |request: &String| -> serde_json::Value {
            serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap()
        };
        assert_eq!(
            body(&requests[1]),
            serde_json::json!({"id":target,"seq":123})
        );
        assert_eq!(body(&requests[1]), body(&requests[3]));
        view.read_with(&cx, |v, _| {
            assert!(v.forking.targets.is_empty());
            assert!(v.forking.pending.is_none());
            assert_eq!(v.sending, [] as [ev_protocol::Input; 0]);
            assert_eq!(v.id, "test");
            assert!(v.notice.is_none());
        });
        opened.read_with(&cx, |events, _| {
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].machine, "test");
            assert_eq!(events[0].session, "forked");
        });
    }
    #[test]
    fn older_server_gives_an_upgrade_action_without_posting_a_fork() {
        let mut cx = TestAppContext::single();
        let (client, worker) = server(vec![(200, r#"{"api":6,"capabilities":[]}"#.into())]);
        let view = view(&mut cx, client);
        view.update(&mut cx, |v, cx| v.fork_from(4, cx));
        cx.run_until_parked();
        assert_eq!(worker.join().unwrap().len(), 1);
        view.read_with(&cx, |v, _| {
            assert!(
                v.notice
                    .as_ref()
                    .unwrap()
                    .contains("Update ev on this machine")
            );
            assert!(v.forking.pending.is_none());
            assert_eq!(v.sending, [] as [ev_protocol::Input; 0]);
        });
    }
}
