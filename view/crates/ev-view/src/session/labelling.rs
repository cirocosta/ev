//! On-demand AI titles and summaries, without changing personal metadata.

use gpui::{
    App, Context, Div, Entity, InteractiveElement, Stateful, Styled, Window, prelude::*, px,
};

use super::SessionView;
use crate::{cards, icons::Icon, theme};

/// The side of a refresh button, which the title bar keeps room for.
pub(super) const REFRESH: f32 = 24.;
/// The refresh controls beside the title and on the Summary header.
pub(crate) const TITLE: &str = "refresh-title";
pub(crate) const SUMMARY: &str = "refresh-summary";

impl SessionView {
    /// Whether the control `id` is built: only while its area is hovered
    /// or a refresh runs, so idle frames pay nothing for it.
    pub(super) fn refresh_shown(&self, id: &'static str) -> bool {
        self.refreshing_label || self.refresh_hover == Some(id)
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
                if v.refresh_hover != next {
                    v.refresh_hover = next;
                    cx.notify();
                }
            });
        }
    }

    pub(crate) fn refresh_label_button(
        id: &'static str,
        pending: bool,
        view: &Entity<Self>,
    ) -> Stateful<Div> {
        let view = view.clone();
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
                cards::Tip(if pending {
                    "Refreshing AI title and summary..."
                } else {
                    "Refresh AI title and summary (keeps custom titles)"
                })
            })
            .into()
        })
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            view.update(cx, Self::refresh_label);
        })
    }

    fn refresh_label(&mut self, cx: &mut Context<Self>) {
        if self.refreshing_label {
            return;
        }
        self.refreshing_label = true;
        self.notice = None;
        cx.notify();
        let (client, session) = (self.client.clone(), self.id.clone());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { client.refresh_label(&session) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.refreshing_label = false;
                if let Err(err) = result {
                    view.notice =
                        Some(format!("Could not refresh the AI title and summary: {err}"));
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

    fn server(answers: Vec<(u16, String)>) -> (Client, std::thread::JoinHandle<Vec<String>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "viewer",
        );
        let worker = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for (status, body) in answers {
                let (mut stream, _) = listener.accept().unwrap();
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
                requests.push(request);
                write!(stream, "HTTP/1.1 {status} Result\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
            requests
        });
        (client, worker)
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
            v.refresh_label(cx);
            v.refresh_label(cx);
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
            v.set_label(Some(fresh), std::collections::HashMap::new(), cx);
            assert_eq!(v.label.as_ref().unwrap().summary, "New summary");
            assert_eq!(v.title(), "Mine");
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
            v.refresh_label(cx);
        });
        cx.run_until_parked();
        view.update(&mut cx, |v, cx| {
            assert!(!v.refreshing_label);
            assert_eq!(v.label, Some(label));
            assert!(v.notice.as_ref().unwrap().contains("try again"));
            v.refresh_label(cx);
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
        // a running refresh shows on both controls; a click on the Summary
        // one leaves the section as it was.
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
