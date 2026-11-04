//! Derived availability of the session's Plan draft.

use super::SessionView;
use crate::{cards::clickable, theme};
use ev_gui::{AnyElement, Context, Entity, IntoElement, ParentElement, Styled, div, prelude::*};

#[derive(Clone, Copy, Default, Debug, PartialEq)]
enum Availability {
    #[default]
    Unchecked,
    Checking,
    Available,
    Missing,
    Failed,
}

#[derive(Default)]
pub(super) struct Draft {
    generation: u64,
    active: bool,
    pending: bool,
    state: Availability,
}

impl SessionView {
    pub(super) fn invalidate_plan(&mut self) {
        self.plan_draft.generation += 1;
        self.plan_draft.pending = false;
        self.plan_draft.state = Availability::Unchecked;
    }

    pub(super) fn refresh_plan(&mut self, cx: &mut Context<Self>) {
        let Some(plan) = &self.transcript.state.planning else {
            return;
        };
        if self.plan_draft.active {
            self.plan_draft.pending = true;
            return;
        }
        let path = plan.path.clone();
        let session = self.id.clone();
        let client = self.client.clone();
        let endpoint = client.endpoint().clone();
        let generation = self.plan_draft.generation;
        self.plan_draft.active = true;
        self.plan_draft.state = Availability::Checking;
        self.panes.redraw_box(cx);
        cx.spawn(async move |this, cx| {
            let request_path = path.clone();
            let request_session = session.clone();
            let result = cx
                .background_executor()
                .spawn(async move { client.file(&request_session, &request_path).map(|_| ()) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.plan_draft.active = false;
                let pending = std::mem::take(&mut view.plan_draft.pending);
                let current = view.plan_draft.generation == generation
                    && view.id == session
                    && view.client.endpoint() == &endpoint
                    && view
                        .transcript
                        .state
                        .planning
                        .as_ref()
                        .is_some_and(|p| p.path == path);
                if pending {
                    view.refresh_plan(cx);
                } else if current {
                    view.plan_draft.state = match result {
                        Ok(()) => Availability::Available,
                        Err(ev_client::Error::Refused { status: 404, .. }) => Availability::Missing,
                        Err(_) => Availability::Failed,
                    };
                    view.panes.redraw_box(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn planning_document(&self, view: &Entity<Self>) -> Option<AnyElement> {
        let plan = self.transcript.state.planning.as_ref()?;
        let mut row = div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .pb_1()
            .text_xs()
            .child(
                div()
                    .text_color(if plan.enabled {
                        theme::planning()
                    } else {
                        theme::faint()
                    })
                    .child(if plan.enabled { "Plan mode" } else { "Plan" }),
            );
        if self.plan_draft.state == Availability::Available {
            let view = view.clone();
            row = row.child(
                clickable("planning-document")
                    .debug_selector(|| "planning-document".into())
                    .text_color(theme::muted())
                    .hover(|s| s.text_color(theme::planning()))
                    .on_click(move |_, _, cx| view.update(cx, Self::open_plan))
                    .child(plan.path.clone()),
            );
        } else {
            row = row.child(
                div()
                    .debug_selector(|| "planning-availability".into())
                    .text_color(theme::muted())
                    .child(match self.plan_draft.state {
                        Availability::Unchecked => "Plan draft not checked",
                        Availability::Checking => "Checking Plan draft…",
                        Availability::Missing => "Plan draft not created yet",
                        Availability::Failed => "Plan draft check failed",
                        Availability::Available => unreachable!(),
                    }),
            );
        }
        let view = view.clone();
        Some(
            row.child(
                clickable("planning-recheck")
                    .text_color(theme::muted())
                    .on_click(move |_, _, cx| view.update(cx, Self::refresh_plan))
                    .child("Recheck"),
            )
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::SessionView;
    use crate::feed::Followed;
    use ev_gui::{AppContext as _, TestAppContext};
    use serde_json::json;

    use super::Availability;
    use std::time::{Duration, Instant};

    fn fixture(statuses: Vec<u16>) -> (ev_client::Client, std::thread::JoinHandle<usize>) {
        use std::io::{BufRead, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = ev_client::Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let worker = std::thread::spawn(move || {
            let mut count = 0;
            for status in statuses {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut stream = loop {
                    if let Ok((stream, _)) = listener.accept() {
                        break stream;
                    }
                    assert!(Instant::now() < deadline, "expected file request");
                    std::thread::sleep(Duration::from_millis(2));
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    request.push_str(&line);
                }
                assert!(request.starts_with("GET /v1/sessions/session/file?path="));
                count += 1;
                if status == 0 {
                    continue;
                }
                let body = if status == 200 {
                    r##"{"path":".ev.local/plans/session.md","content":"# Draft","version":"v1"}"##
                } else {
                    "denied"
                };
                write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            count
        });
        (client, worker)
    }

    fn events(view: &ev_gui::Entity<SessionView>, cx: &mut TestAppContext, kinds: &[&str]) {
        view.update(cx, |v, cx| {
            let mut state = v.transcript.state.clone();
            let mut batch = Vec::new();
            for kind in kinds {
                let expanded = if *kind == "turn.end" { vec!["turn.start", "turn.end"] } else { vec![*kind] };
                for kind in expanded {
                    let value = json!({"type":kind,"seq":state.last_seq+1,"time":"2026-10-29T12:00:00Z", "planning":{"enabled":false}, "session":{"id":"session","cwd":"/synthetic"}, "turn_start":{"id":"turn"}, "turn_end":{"id":"turn","status":"ok"}, "workspace_ready":{"id":"session","path":"/synthetic","branch":"test","commit":"abc"}});
                    let event: ev_protocol::Event = serde_json::from_value(value).unwrap();
                    if kind != "live" { state.apply(&event).expect("fixture events must be admissible"); }
                    batch.push(Followed::Signal(ev_client::Signal::Event(Box::new(event))));
                }
            }
            v.apply(batch, cx);
        });
    }

    fn settle(view: &ev_gui::Entity<SessionView>, cx: &mut TestAppContext, state: Availability) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            if view.read_with(cx, |v, _| v.plan_draft.state == state) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "availability did not settle to {state:?}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn planning_replay_retry_errors_and_external_changes() {
        let mut cx = TestAppContext::single();
        let (client, worker) = fixture(vec![404, 403, 0, 200, 404]);
        let view = cx.new(|cx| {
            let (_, rx) = async_channel::unbounded();
            SessionView::with_feed(
                "machine".into(),
                "session".into(),
                crate::bench_client(),
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        view.update(&mut cx, |v, _| v.client = client);
        events(
            &view,
            &mut cx,
            &["session", "planning", "turn.end", "planning"],
        );
        cx.run_until_parked();
        view.read_with(&cx, |v, _| {
            assert_eq!(v.plan_draft.state, Availability::Unchecked);
        });
        events(&view, &mut cx, &["live"]);
        cx.run_until_parked();
        settle(&view, &mut cx, Availability::Missing);
        for expected in [
            Availability::Failed,
            Availability::Failed,
            Availability::Available,
            Availability::Missing,
        ] {
            view.update(&mut cx, SessionView::refresh_plan);
            cx.run_until_parked();
            settle(&view, &mut cx, expected);
        }
        assert_eq!(worker.join().unwrap(), 5);
    }

    #[test]
    fn planning_coalesces_and_invalidates_reset_in_same_batch() {
        let mut cx = TestAppContext::single();
        let (client, worker) = fixture(vec![404, 200]);
        let view = cx.new(|cx| {
            let (_, rx) = async_channel::unbounded();
            SessionView::with_feed(
                "machine".into(),
                "session".into(),
                crate::bench_client(),
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        view.update(&mut cx, |v, _| v.client = client);
        events(&view, &mut cx, &["session", "planning", "live"]);
        events(&view, &mut cx, &["planning", "turn.end", "workspace_ready"]);
        view.update(&mut cx, |v, cx| v.apply(vec![Followed::Signal(ev_client::Signal::Reset), Followed::Signal(ev_client::Signal::Event(Box::new(serde_json::from_value(json!({"type":"session","seq":1,"time":"2026-10-29T12:00:00Z","session":{"id":"session","cwd":"/synthetic"}})).unwrap()))), Followed::Signal(ev_client::Signal::Event(Box::new(serde_json::from_value(json!({"type":"planning","seq":2,"time":"2026-10-29T12:00:00Z","planning":{"enabled":false}})).unwrap()))), Followed::Signal(ev_client::Signal::Event(Box::new(serde_json::from_value(json!({"type":"live","time":"2026-10-29T12:00:00Z"})).unwrap())))], cx));
        view.read_with(&cx, |v, _| {
            assert_eq!(v.plan_draft.state, Availability::Unchecked);
            assert!(v.plan_draft.active);
            assert!(v.plan_draft.pending);
        });
        settle(&view, &mut cx, Availability::Available);
        assert_eq!(worker.join().unwrap(), 2);
    }

    #[test]
    fn planning_live_lifecycle_and_replaced_client_reject_old_response() {
        let mut cx = TestAppContext::single();
        let (client, worker) = fixture(vec![404, 200, 404, 200, 200]);
        let view = cx.new(|cx| {
            let (_, rx) = async_channel::unbounded();
            SessionView::with_feed(
                "machine".into(),
                "session".into(),
                crate::bench_client(),
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        view.update(&mut cx, |v, _| v.client = client);
        events(&view, &mut cx, &["session", "planning", "live"]);
        settle(&view, &mut cx, Availability::Missing);
        for (kind, expected) in [
            ("planning", Availability::Available),
            ("turn.end", Availability::Missing),
            ("workspace_ready", Availability::Available),
        ] {
            events(&view, &mut cx, &[kind]);
            settle(&view, &mut cx, expected);
        }
        view.update(&mut cx, |v, cx| {
            v.refresh_plan(cx);
            v.refresh_client(&crate::bench_client(), cx);
            assert_eq!(v.plan_draft.state, Availability::Unchecked);
        });
        cx.run_until_parked();
        view.read_with(&cx, |v, _| {
            assert_eq!(v.plan_draft.state, Availability::Unchecked);
        });
        assert_eq!(worker.join().unwrap(), 5);
        events(&view, &mut cx, &["session", "planning", "live"]);
        settle(&view, &mut cx, Availability::Failed);
    }

    #[ev_gui::test]
    fn planning_recheck_invalidates_cached_composer_before_response(cx: &mut TestAppContext) {
        let (client, worker) = fixture(vec![200]);
        let (view, cx) = cx.add_window_view(|_, cx| {
            let (_, rx) = async_channel::unbounded();
            SessionView::with_feed(
                "machine".into(),
                "session".into(),
                crate::bench_client(),
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        view.update(cx, |v, cx| {
            v.client = client;
            v.transcript.state.planning = Some(ev_protocol::PlanningState {
                enabled: false,
                path: ".ev.local/plans/session.md".into(),
            });
            v.refresh_plan(cx);
        });
        cx.run_until_parked();
        assert_eq!(worker.join().unwrap(), 1);
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("planning-document").is_some());
        view.update(cx, |v, cx| {
            v.client = crate::bench_client();
            v.refresh_plan(cx);
        });
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(
            cx.debug_bounds("planning-document").is_none(),
            "checking must retire the cached available link immediately"
        );
        assert!(cx.debug_bounds("planning-availability").is_some());
        cx.run_until_parked();
    }

    #[ev_gui::test]
    fn planning_destination_is_not_an_openable_document_before_verification(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| {
            let (_, rx) = async_channel::unbounded();
            SessionView::with_feed(
                "machine".into(),
                "session".into(),
                crate::bench_client(),
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        view.update(cx, |view, cx| {
            let events = [
                json!({"type":"session","session":{"id":"session","cwd":"/synthetic"}}),
                json!({"type":"planning","planning":{"enabled":true}}),
                json!({"type":"planning","planning":{"enabled":false}}),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, mut value)| {
                value["seq"] = json!(i + 1);
                value["time"] = json!("2026-10-29T12:00:00Z");
                Followed::Signal(ev_client::Signal::Event(Box::new(
                    serde_json::from_value(value).unwrap(),
                )))
            })
            .collect();
            view.apply(events, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(
            cx.debug_bounds("planning-document").is_none(),
            "a reserved path is not proof of an existing draft"
        );
        view.read_with(cx, |view, _| {
            assert!(!view.transcript.state.planning.as_ref().unwrap().enabled);
            assert!(!view.files.visible);
        });
    }
}
