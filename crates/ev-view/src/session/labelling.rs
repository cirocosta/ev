//! On-demand AI labels. Title refresh also returns a custom title to auto.

use gpui::{
    App, Context, Div, Entity, InteractiveElement, Stateful, Styled, Window, prelude::*, px,
};

use super::{Field, SessionView};
use crate::{cards, icons::Icon, theme};

/// The side of a refresh button, which the title bar keeps room for.
pub(super) const REFRESH: f32 = 24.;
/// The refresh controls beside the title and on the Plan or Summary header.
pub(crate) const TITLE: &str = "refresh-title";
pub(crate) const SUMMARY: &str = "refresh-summary";

impl SessionView {
    fn label_refresh_supported(&self) -> bool {
        let state = &self.transcript.state;
        let session = &state.session;
        !state.closed
            && !session.general
            && session.aside.is_none()
            && session.parent.is_none()
            && session.companion.is_none()
    }

    /// Whether the control `id` is built: only while its area is hovered
    /// or a refresh runs, so idle frames pay nothing for it.
    pub(super) fn refresh_shown(&self, id: &'static str) -> bool {
        self.label_refresh_supported() && (self.refreshing_label || self.refresh_hover == Some(id))
    }

    /// Notes the pointer entering or leaving the area of control `id`.
    pub(crate) fn hover_refresh(
        id: &'static str,
        view: &Entity<Self>,
    ) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
        let view = view.downgrade();
        move |hovered, _, cx| {
            let _ = view.update(cx, |v, cx| {
                let next = if *hovered {
                    Some(id)
                } else {
                    v.refresh_hover.filter(|h| *h != id)
                };
                // leaving the title disarms replacing its custom text.
                let armed = v.replacing_title && next == Some(TITLE);
                if v.refresh_hover != next || v.replacing_title != armed {
                    v.refresh_hover = next;
                    v.replacing_title = armed;
                    cx.notify();
                }
            });
        }
    }

    /// The refresh control `id`. The title's control replaces a `custom`
    /// title, so its first click only arms it and `armed` asks for a
    /// second.
    pub(crate) fn refresh_label_button(
        id: &'static str,
        pending: bool,
        custom: bool,
        armed: bool,
        view: &Entity<Self>,
    ) -> Stateful<Div> {
        let view = view.clone();
        let replaces = id == TITLE && custom;
        if replaces && armed && !pending {
            return cards::clickable(gpui::ElementId::Name("replace-title".into()))
                .debug_selector(|| "replace-title".into())
                .flex_none()
                .h(px(REFRESH))
                .px_1p5()
                .flex()
                .items_center()
                .rounded(px(5.))
                .text_size(px(12.))
                .text_color(theme::attention())
                .hover(|b| b.bg(theme::hover()))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    view.update(cx, |view, cx| view.press_refresh(TITLE, cx));
                })
                .child("Click again to replace the custom title");
        }
        cards::icon_button(
            id,
            if pending {
                Icon::Loader
            } else {
                Icon::RotateCw
            },
            theme::faint(),
        )
        .debug_selector(move || id.into())
        .size(px(REFRESH))
        .p_0()
        .flex_none()
        .when(pending, |button| button.opacity(0.5).cursor_default())
        .tooltip(move |_, cx| {
            cx.new(|_| {
                cards::Tip(match (pending, replaces, custom) {
                    (true, _, _) => "Refreshing AI title and summary...",
                    (_, true, _) => "Replace the custom title with an AI title",
                    (_, _, true) => "Refresh AI summary (keeps the custom title)",
                    _ => "Refresh AI title and summary",
                })
            })
            .into()
        })
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            view.update(cx, |view, cx| view.press_refresh(id, cx));
        })
    }

    /// A click on control `id`: the title's first click over a custom
    /// title arms the replacement, the second makes it.
    fn press_refresh(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if !self.label_refresh_supported() {
            return;
        }
        if id == TITLE && self.set_by_person(Field::Title) && !self.replacing_title {
            self.replacing_title = true;
            cx.notify();
        } else {
            self.refresh_label(id, cx);
        }
    }

    fn refresh_label(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if self.refreshing_label || !self.label_refresh_supported() {
            return;
        }
        self.refreshing_label = true;
        self.replacing_title = false;
        self.notice = None;
        cx.notify();
        let title = self
            .transcript
            .state
            .meta
            .title
            .clone()
            .filter(|_| id == TITLE);
        let (client, session) = (self.client.clone(), self.id.clone());
        cx.spawn(async move |this, cx| {
            let (label_client, label_session) = (client.clone(), session.clone());
            let mut result = cx
                .background_executor()
                .spawn(async move { label_client.refresh_label(&label_session) })
                .await
                .map(|_| ())
                .map_err(|err| format!("Could not refresh the AI title and summary: {err}"));
            // only a successful title refresh discards the override. Do not
            // discard a newer edit received while the model was running.
            let reset = result.is_ok()
                && title.is_some()
                && this
                    .update(cx, |view, _| view.transcript.state.meta.title == title)
                    .unwrap_or(false);
            if let Some(title) = title.filter(|_| reset) {
                result = cx
                    .background_executor()
                    .spawn(async move { client.reset_title(&session, &title) })
                    .await
                    .map_err(|err| {
                        format!("AI label refreshed, but could not replace the custom title: {err}")
                    });
            }
            let _ = this.update(cx, |view, cx| {
                view.refreshing_label = false;
                if let Err(err) = result {
                    view.notice = Some(err);
                }
                // keep the listing as the sole label source; an older
                // in-flight listing could undo an optimistic response.
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::super::SessionView;
    use super::{SUMMARY, TITLE};
    use ev_client::{Client, Endpoint, Label};
    use gpui::{AppContext as _, Entity, TestAppContext, px};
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
                write!(stream, "HTTP/1.1 {status} Result\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
            requests
        });
        (client, worker)
    }

    #[test]
    fn refresh_controls_exclude_unsupported_sessions() {
        let mut cx = TestAppContext::single();
        let view = view(&mut cx, crate::bench_client());
        view.update(&mut cx, |v, cx| {
            v.refresh_hover = Some(TITLE);
            assert!(v.refresh_shown(TITLE));
            for metadata in [
                serde_json::json!({"general":true}),
                serde_json::json!({"aside":{"root":"root"}}),
                serde_json::json!({"parent":{"session":"root"}}),
                serde_json::json!({"companion":{"root":"root"}}),
            ] {
                v.transcript.state.session = serde_json::from_value(metadata).unwrap();
                v.refreshing_label = true;
                assert!(!v.refresh_shown(TITLE));
                assert!(!v.refresh_shown(SUMMARY));
                v.refreshing_label = false;
                v.press_refresh(TITLE, cx);
                assert!(!v.refreshing_label);
                assert!(!v.replacing_title);
                assert!(v.notice.is_none());
            }
            v.transcript.state.session = ev_protocol::Session::default();
            v.transcript.state.closed = true;
            assert!(!v.refresh_shown(TITLE));
            v.refresh_label(SUMMARY, cx);
            assert!(!v.refreshing_label);
        });
    }

    #[test]
    fn refresh_is_guarded_and_listings_keep_ownership_of_labels() {
        let mut cx = TestAppContext::single();
        let fresh = Label {
            title: "Fresh".into(),
            summary: "New summary".into(),
            ..Label::default()
        };
        let (client, worker) = server(vec![(
            200,
            r#"{"title":"Fresh","summary":"New summary"}"#.into(),
        )]);
        let view = view(&mut cx, client);
        view.update(&mut cx, |v, cx| {
            v.label = Some(Label {
                title: "Old".into(),
                ..Label::default()
            });
            v.transcript.state.meta = serde_json::from_value(serde_json::json!({
                "title": {"text": "Mine", "client": "viewer", "time": "2026-10-19T10:00:00Z"}
            }))
            .unwrap();
            v.refresh_label(SUMMARY, cx);
            v.refresh_label(SUMMARY, cx);
            assert!(v.refreshing_label);
        });
        cx.run_until_parked();
        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].starts_with("POST /v1/sessions/test/label HTTP/1.1\r\n"));
        assert!(
            requests[0]
                .to_ascii_lowercase()
                .contains("x-ev-client: viewer\r\n")
        );
        view.update(&mut cx, |v, cx| {
            assert!(!v.refreshing_label);
            assert!(v.notice.is_none());
            assert_eq!(v.label.as_ref().unwrap().title, "Old");
            v.set_label(Some(fresh), std::rc::Rc::default(), cx);
            assert_eq!(v.label.as_ref().unwrap().summary, "New summary");
            assert_eq!(v.title(), "Mine");
        });
    }

    #[test]
    fn title_refresh_clears_the_custom_title_after_generation() {
        let mut cx = TestAppContext::single();
        let (client, worker) = server(vec![
            (200, r#"{"title":"Fresh","summary":"New summary"}"#.into()),
            (200, "{}".into()),
        ]);
        let view = view(&mut cx, client);
        view.update(&mut cx, |v, cx| {
            v.transcript.state.meta = serde_json::from_value(serde_json::json!({
                "title": {"text": "test", "client": "viewer"},
                "description": {"text": "My goal", "client": "viewer"}
            }))
            .unwrap();
            v.refresh_label(TITLE, cx);
        });
        cx.run_until_parked();
        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 2, "refresh must reset the title to auto");
        assert!(requests[0].starts_with("POST /v1/sessions/test/label HTTP/1.1\r\n"));
        assert!(requests[1].starts_with("POST /v1/sessions/test/meta HTTP/1.1\r\n"));
        let body = requests[1].split_once("\r\n\r\n").unwrap().1;
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(body).unwrap(),
            serde_json::json!({"title": "", "if_title": {"text": "test", "client": "viewer", "time": null}})
        );
        view.update(&mut cx, |v, cx| {
            assert!(!v.refreshing_label);
            assert!(v.notice.is_none());
            // the stream, not the HTTP response, owns personal metadata.
            assert_eq!(v.title(), "test");
            v.transcript.state.meta.edit(
                &ev_protocol::MetaChange {
                    title: Some(String::new()),
                    ..Default::default()
                },
                ev_protocol::Time::default(),
            );
            v.set_label(
                Some(Label {
                    title: "Fresh".into(),
                    ..Default::default()
                }),
                std::rc::Rc::default(),
                cx,
            );
            assert_eq!(v.title(), "Fresh");
            assert_eq!(v.description().unwrap().text, "My goal");
        });
    }

    #[test]
    fn replacing_a_custom_title_takes_a_second_click() {
        let mut cx = TestAppContext::single();
        let (client, worker) = server(vec![
            (200, r#"{"title":"Fresh"}"#.into()),
            (200, "{}".into()),
        ]);
        let view = view(&mut cx, client);
        view.update(&mut cx, |v, cx| {
            v.transcript.state.meta.title = Some(ev_protocol::Edited {
                text: "Mine".into(),
                ..Default::default()
            });
            v.press_refresh(TITLE, cx);
            assert!(v.replacing_title && !v.refreshing_label, "first click arms");
            v.press_refresh(TITLE, cx);
            assert!(v.refreshing_label && !v.replacing_title);
        });
        cx.run_until_parked();
        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[1].starts_with("POST /v1/sessions/test/meta HTTP/1.1\r\n"));
    }

    #[test]
    fn an_automatic_title_refreshes_on_the_first_click() {
        let mut cx = TestAppContext::single();
        let (client, worker) = server(vec![(200, r#"{"title":"Fresh"}"#.into())]);
        let view = view(&mut cx, client);
        view.update(&mut cx, |v, cx| {
            v.press_refresh(TITLE, cx);
            assert!(v.refreshing_label && !v.replacing_title);
        });
        cx.run_until_parked();
        assert_eq!(worker.join().unwrap().len(), 1);
    }

    #[test]
    fn title_refresh_failure_keeps_the_custom_title() {
        for (answers, notice) in [
            (
                vec![(503, r#"{"error":"try again","code":"unavailable"}"#.into())],
                "Could not refresh the AI title and summary:",
            ),
            (
                vec![
                    (200, r#"{"title":"Fresh"}"#.into()),
                    (500, r#"{"error":"disk full","code":"internal"}"#.into()),
                ],
                "AI label refreshed, but could not replace the custom title:",
            ),
        ] {
            let mut cx = TestAppContext::single();
            let count = answers.len();
            let (client, worker) = server(answers);
            let view = view(&mut cx, client);
            view.update(&mut cx, |v, cx| {
                v.transcript.state.meta.title = Some(ev_protocol::Edited {
                    text: "test".into(),
                    ..Default::default()
                });
                v.refresh_label(TITLE, cx);
            });
            cx.run_until_parked();
            assert_eq!(worker.join().unwrap().len(), count);
            view.read_with(&cx, |v, _| {
                assert!(!v.refreshing_label);
                assert_eq!(v.title(), "test");
                assert!(v.notice.as_ref().unwrap().starts_with(notice));
            });
        }
    }

    #[test]
    fn title_refresh_preserves_a_newer_custom_title() {
        let mut cx = TestAppContext::single();
        let (client, worker) = server(vec![(200, r#"{"title":"Fresh"}"#.into())]);
        let view = view(&mut cx, client);
        view.update(&mut cx, |v, cx| {
            v.transcript.state.meta.title = Some(ev_protocol::Edited {
                text: "test".into(),
                ..Default::default()
            });
            v.refresh_label(TITLE, cx);
            // an edit arrives after the click, before the refresh completes.
            v.transcript.state.meta.title.as_mut().unwrap().text = "Newer edit".into();
        });
        cx.run_until_parked();
        assert_eq!(worker.join().unwrap().len(), 1);
        view.read_with(&cx, |v, _| {
            assert!(!v.refreshing_label);
            assert!(v.notice.is_none());
            assert_eq!(v.title(), "Newer edit");
        });
    }

    #[test]
    fn failed_refresh_keeps_the_label_and_allows_retry() {
        let mut cx = TestAppContext::single();
        let label = Label {
            title: "Existing".into(),
            ..Label::default()
        };
        let (client, worker) = server(vec![
            (503, r#"{"error":"try again","code":"unavailable"}"#.into()),
            (200, r#"{"title":"Existing"}"#.into()),
        ]);
        let view = view(&mut cx, client);
        view.update(&mut cx, |v, cx| {
            v.label = Some(label.clone());
            v.refresh_label(SUMMARY, cx);
        });
        cx.run_until_parked();
        view.update(&mut cx, |v, cx| {
            assert!(!v.refreshing_label);
            assert_eq!(v.label, Some(label));
            assert!(v.notice.as_ref().unwrap().contains("try again"));
            v.refresh_label(SUMMARY, cx);
            assert!(v.refreshing_label);
        });
        cx.run_until_parked();
        assert_eq!(worker.join().unwrap().len(), 2);
        view.read_with(&cx, |v, _| assert!(!v.refreshing_label));
    }

    #[gpui::test]
    fn refresh_controls_show_on_hover_and_clicks_stay_theirs(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| {
            let (_tx, rx) = async_channel::unbounded();
            SessionView::with_feed(
                "test".into(),
                "test".into(),
                crate::bench_client(),
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        cx.simulate_resize(gpui::size(px(1200.), px(800.)));
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear();
            });
        };
        view.update(cx, |v, cx| {
            v.label = Some(ev_client::Label {
                summary: "Old summary".into(),
                ..ev_client::Label::default()
            });
            cx.notify();
        });
        draw(cx);
        // idle frames build neither control.
        assert!(cx.debug_bounds(TITLE).is_none());
        assert!(cx.debug_bounds(SUMMARY).is_none());
        let crumbs = cx.debug_bounds("bar-crumbs").unwrap();
        cx.simulate_mouse_move(crumbs.center(), None, gpui::Modifiers::default());
        draw(cx);
        view.read_with(cx, |v, _| assert_eq!(v.refresh_hover, Some(TITLE)));
        let button = cx.debug_bounds(TITLE).unwrap();
        cx.simulate_click(button.center(), gpui::Modifiers::default());
        view.update(cx, |v, _| {
            // the bench client reaches no server: the refresh ran and failed.
            let notice = v.notice.as_deref().unwrap_or_default();
            assert!(notice.starts_with("Could not refresh"), "{notice}");
            assert!(v.naming.is_none(), "refresh must not open title editing");
            v.refreshing_label = true;
        });
        // a running refresh shows on both controls; a click on the one of
        // the Summary section (a label without a plan) leaves it as it was.
        for folded in [false, true] {
            view.update(cx, |v, cx| {
                if folded {
                    v.closed_sections.insert("Summary");
                } else {
                    v.closed_sections.remove("Summary");
                }
                cx.notify();
            });
            draw(cx);
            let button = cx.debug_bounds(SUMMARY).unwrap();
            cx.simulate_click(button.center(), gpui::Modifiers::default());
            view.read_with(cx, |v, _| {
                assert_eq!(v.closed_sections.contains("Summary"), folded);
            });
        }
    }
}
