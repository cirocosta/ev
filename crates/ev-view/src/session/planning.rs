//! Derived availability of the session's Plan draft.

use super::SessionView;
use crate::{
    cards::{self, clickable},
    icons::Icon,
    theme,
};
use ev_gui::{
    AnyElement, Context, Entity, IntoElement, ParentElement, Styled, div, prelude::*, px,
};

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
    file: Option<ev_protocol::FileContent>,
    attempt: Option<ev_protocol::Input>,
    submitting: bool,
}

impl SessionView {
    pub(super) fn invalidate_plan(&mut self) {
        self.plan_draft.generation += 1;
        self.plan_draft.pending = false;
        self.plan_draft.state = Availability::Unchecked;
        self.plan_draft.file = None;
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
        cx.notify();
        cx.spawn(async move |this, cx| {
            let request_path = path.clone();
            let request_session = session.clone();
            let result = cx
                .background_executor()
                .spawn(async move { client.file(&request_session, &request_path) })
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
                        Ok(file) => {
                            view.plan_draft.file = Some(file);
                            Availability::Available
                        }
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

    pub(super) fn settle_plan_attempt(&mut self) {
        if self
            .plan_draft
            .attempt
            .as_ref()
            .is_some_and(|input| self.transcript.state.seen(&input.id))
        {
            self.plan_draft.attempt = None;
            self.plan_draft.submitting = false;
        }
    }

    pub(super) fn implement_plan(
        &mut self,
        claim: bool,
        draft: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        self.settle_plan_attempt();
        let composer = self.editor.read(cx).text().trim();
        let command_draft =
            draft.is_some() && matches!(composer, "/plan implement" | "/plan implement goal");
        if self.plan_draft.submitting
            || self.fork_composer.is_some()
            || !self.fork_recoveries.is_empty()
            || self.file_blocks_close(cx)
            || self.plan_editor_uncertain()
            || (!composer.is_empty() && !command_draft)
            || self.dirty_draft(cx)
            || !self.attaching.pending.is_empty()
            || self.has_image_edit(cx)
            || !self.sending.is_empty()
            || self.submitting.is_some()
            || (!self.reviewing.drafts.comments.is_empty() || self.reviewing.composing.is_some())
        {
            self.notice = Some("Finish pending sends/saves and resolve local drafts, attachments, review comments, or uncertain file saves before implementing. Your work is kept.".into());
            return;
        }
        let input = if let Some(attempt) = &self.plan_draft.attempt {
            attempt.clone()
        } else {
            if let Err(notice) = self.transcript.state.planning_switch_ready() {
                self.notice = Some(notice);
                return;
            }
            let Some((proposal, file)) = self
                .transcript
                .state
                .planning
                .as_ref()
                .filter(|p| p.enabled)
                .and_then(|p| p.proposal.as_ref())
                .zip(self.plan_draft.file.as_ref())
                .filter(|(p, f)| {
                    self.plan_draft.state == Availability::Available && p.version == f.version
                })
            else {
                self.notice = Some("Review the saved plan and have the model present it again before implementing.".into());
                self.refresh_plan(cx);
                return;
            };
            ev_protocol::Input {
                id: ev_client::new_input_id(),
                text: ev_protocol::IMPLEMENT_PLAN_TEXT.into(),
                mode: "steer".into(),
                implementation: Some(ev_protocol::PlanImplementation {
                    goal: true,
                    version: proposal.version.clone(),
                    content: file.content.clone(),
                }),
                ..Default::default()
            }
        };
        self.plan_draft.attempt = Some(input.clone());
        self.plan_draft.submitting = true;
        self.sending.push(input.clone());
        self.notice = None;
        let sent = input.clone();
        self.run(
            claim,
            move |client, session| client.submit(session, &sent),
            move |view, result, cx| {
                let accepted = result.is_ok() || view.transcript.state.seen(&input.id);
                view.finish_draft(draft, accepted, cx);
                view.settle_plan_attempt();
                if let Err(error) = result {
                    view.sending.retain(|s| s.id != input.id);
                    view.plan_draft.submitting = false;
                    if !accepted {
                        view.failed("implement the plan", &error);
                        if error.code().is_some_and(|code| {
                            matches!(code, "conflict" | "invalid" | "not_controller")
                        }) {
                            view.plan_draft.attempt = None;
                        }
                        view.refresh_plan(cx);
                    }
                }
                view.panes.redraw_box(cx);
                cx.notify();
            },
        );
        self.panes.redraw_box(cx);
        cx.notify();
    }

    fn implementation_action(view: &Entity<Self>, label: &'static str) -> AnyElement {
        let view = view.clone();
        clickable("planning-implement")
            .min_w(px(96.))
            .debug_selector(|| "planning-implement".into())
            .text_color(theme::planning())
            .on_click(move |_, _, cx| {
                view.update(cx, |v, cx| {
                    v.command(crate::commands::Command::Plan, Some("implement".into()), cx);
                });
            })
            .child(label)
            .into_any_element()
    }

    pub(super) fn inspector_plan(&self, view: &Entity<Self>) -> Option<AnyElement> {
        let plan = self.transcript.state.planning.as_ref()?;
        let row = div().min_w_0().text_xs().text_color(theme::muted());
        Some(if self.plan_draft.state == Availability::Available {
            let view = view.clone();
            row.child(
                clickable("inspector-plan-draft")
                    .debug_selector(|| "inspector-plan-draft".into())
                    .focusable()
                    .tab_index(0)
                    .focus(|s| s.bg(theme::hover()).text_color(theme::text()))
                    .on_key_down(ev_view_ui::controls::plain_tab_navigation)
                    .min_w_0()
                    .w_full()
                    .truncate()
                    .text_color(theme::link())
                    .on_click(move |_, _, cx| view.update(cx, Self::open_plan))
                    .child(plan.path.clone()),
            )
            .into_any_element()
        } else {
            let owner = view.clone();
            row.debug_selector(|| "inspector-plan-availability".into())
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(match self.plan_draft.state {
                    Availability::Unchecked => "Plan draft not checked",
                    Availability::Checking => "Checking Plan draft…",
                    Availability::Missing => "Plan draft not created yet",
                    Availability::Failed => "Plan draft check failed",
                    Availability::Available => unreachable!(),
                })
                .when(self.plan_draft.state != Availability::Checking, |row| {
                    row.child(
                        clickable("inspector-plan-recheck")
                            .debug_selector(|| "inspector-plan-recheck".into())
                            .flex_none()
                            .flex()
                            .items_center()
                            .focusable()
                            .tab_index(0)
                            .focus(|s| s.bg(theme::hover()).text_color(theme::text()))
                            .on_key_down(ev_view_ui::controls::plain_tab_navigation)
                            .h(px(22.))
                            .px_2()
                            .rounded(px(5.))
                            .hover(|s| s.bg(theme::hover()).text_color(theme::text()))
                            .on_click(move |_, _, cx| owner.update(cx, Self::refresh_plan))
                            .child("Recheck"),
                    )
                })
                .into_any_element()
        })
    }

    pub(super) fn planning_document(&self, view: &Entity<Self>) -> Option<AnyElement> {
        let plan = self.transcript.state.planning.as_ref()?;
        // the inspector keeps draft access after accepting a goal.
        if !plan.enabled
            && self
                .goal_status()
                .is_some_and(|stand| stand != crate::composer::Stand::Cleared)
        {
            return None;
        }
        let matching = plan.enabled
            && plan.proposal.as_ref().is_some_and(|proposal| {
                self.plan_draft.state == Availability::Available
                    && self.plan_draft.file.as_ref().is_some_and(|file| {
                        file.version == proposal.version && !file.content.trim().is_empty()
                    })
            });
        let ready = matching && self.transcript.state.planning_switch_ready().is_ok();
        let (label, color) = match (ready, plan.enabled) {
            (true, _) => ("Plan ready", theme::planning()),
            (false, true) => ("Plan mode", theme::planning()),
            (false, false) => ("Plan", theme::faint()),
        };
        let mut row = div()
            .flex()
            .flex_wrap()
            .min_w_0()
            .items_center()
            .gap_2()
            .px_2()
            .pb_1()
            .text_xs()
            .child(div().text_color(color).child(label));
        if self.plan_draft.state == Availability::Available {
            let view = view.clone();
            row = row.child(
                clickable("planning-document")
                    .flex_1()
                    .min_w_0()
                    .truncate()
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
        if plan.enabled
            && plan.proposal.is_some()
            && self.plan_draft.state == Availability::Available
            && !matching
        {
            row = row.child(
                div()
                    .debug_selector(|| "planning-changed".into())
                    .text_color(theme::muted())
                    .child("Plan changed; review and present it again"),
            );
        }
        let mut actions = div().flex().min_w_0().items_center().gap_2();
        if ready || self.plan_draft.attempt.is_some() {
            actions = actions.child(Self::implementation_action(
                view,
                if self.plan_draft.submitting {
                    "Implementing…"
                } else if self.plan_draft.attempt.is_some() {
                    "Retry implementation"
                } else {
                    "Implement until verified"
                },
            ));
        }
        let view = view.clone();
        Some(
            row.child(
                actions.child(
                    cards::icon_button("planning-recheck", Icon::RotateCw, theme::muted())
                        .debug_selector(|| "planning-recheck".into())
                        .size(px(24.))
                        .p_0()
                        .flex_none()
                        .tooltip(|_, cx| cx.new(|_| cards::Tip("Recheck plan")).into())
                        .on_click(move |_, _, cx| view.update(cx, Self::refresh_plan)),
                ),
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
            if view.read_with(cx, |v, _| {
                !v.plan_draft.submitting && v.plan_draft.state == state
            }) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "availability did not settle to {state:?}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn implementation_client() -> (
        ev_client::Client,
        std::thread::JoinHandle<ev_protocol::Input>,
    ) {
        use std::io::{BufRead as _, Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = ev_client::Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "viewer",
        );
        let worker = std::thread::spawn(move || {
            let mut posts = Vec::new();
            // the client sends an input up to three times: the first
            // submit's three get no reply, the second's three a 503, and
            // the last one none.
            while posts.len() < 7 {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                if head.starts_with("GET ") {
                    let body = r##"{"path":".ev.local/plans/session.md","content":"# Changed","version":"v2"}"##;
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                } else {
                    assert!(head.starts_with("POST /v1/sessions/session/commands "));
                    posts.push(body);
                    if (4..=6).contains(&posts.len()) {
                        let body = r#"{"code":"unavailable","error":"storage outcome unresolved"}"#;
                        write!(stream, "HTTP/1.1 503 Service Unavailable\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                    }
                    // all other replies are lost, including the confirmed final input.
                }
            }
            assert!(posts.iter().all(|p| p == &posts[0]));
            serde_json::from_slice::<ev_protocol::Input>(&posts[0]).unwrap()
        });
        (client, worker)
    }

    fn legacy_attempt() -> ev_protocol::Input {
        ev_protocol::Input {
            id: ev_client::new_input_id(),
            text: ev_protocol::IMPLEMENT_PLAN_TEXT.into(),
            mode: "steer".into(),
            implementation: Some(ev_protocol::PlanImplementation {
                goal: false,
                version: "v1".into(),
                content: "# Accepted".into(),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn planning_implementation_keeps_snapshot_on_lost_reply_and_preserves_local_work() {
        for (newer_draft, legacy) in [(None, false), (Some("newer draft"), false), (None, true)] {
            let (client, worker) = implementation_client();
            let (completed, completion) = std::sync::mpsc::channel();
            let mut cx = TestAppContext::single();
            let view = cx.new(|cx| crate::session::closed_view("machine", "session", cx));
            events(&view, &mut cx, &["session", "planning"]);
            view.update(&mut cx, |v, cx| {
                v.client = client;
                let planning = v.transcript.state.planning.as_mut().unwrap();
                planning.enabled = true;
                planning.proposal = Some(ev_protocol::PlanProposal {
                    version: "v1".into(),
                });
                v.plan_draft.file = Some(ev_protocol::FileContent {
                    path: planning.path.clone(),
                    content: "# Accepted".into(),
                    version: "v1".into(),
                    git_head: None,
                });
                v.plan_draft.state = Availability::Available;
                if legacy {
                    v.plan_draft.attempt = Some(legacy_attempt());
                }
                v.command(crate::commands::Command::Plan, Some("implement".into()), cx);
                assert!(v.plan_draft.submitting);
                // repeated clicks never enqueue a second identity.
                v.implement_plan(false, None, cx);
            });
            settle(&view, &mut cx, Availability::Available);
            view.update(&mut cx, |v, cx| {
                assert_eq!(v.plan_draft.file.as_ref().unwrap().version, "v2");
                let attempt = v.plan_draft.attempt.clone().unwrap();
                v.set_box("keep my draft", cx);
                v.implement_plan(false, None, cx);
                assert!(!v.plan_draft.submitting);
                assert_eq!(v.box_text(cx), "keep my draft");
                assert_eq!(v.plan_draft.attempt.as_ref(), Some(&attempt));
                v.set_box("", cx);
                v.implement_plan(false, None, cx);
            });
            settle(&view, &mut cx, Availability::Available);
            view.update(&mut cx, |v, cx| {
                assert_eq!(
                    v.plan_draft
                        .attempt
                        .as_ref()
                        .unwrap()
                        .implementation
                        .as_ref()
                        .unwrap()
                        .version,
                    "v1",
                    "unavailable must retain the attempted revision, not the refreshed file"
                );
                v.set_box("/plan implement", cx);
                let (revision, _) = v.editor.read(cx).draft_snapshot().unwrap();
                v.implement_plan(false, Some(revision), cx);
                if let Some(text) = newer_draft {
                    v.set_box(text, cx);
                }
                let input = v.plan_draft.attempt.clone().unwrap();
                let event = json!({
                    "seq":v.transcript.state.last_seq + 1,
                    "time":"2026-10-29T12:00:00Z", "type":"input", "input":input,
                });
                v.apply(
                    vec![Followed::Signal(ev_client::Signal::Event(Box::new(
                        serde_json::from_value(event).unwrap(),
                    )))],
                    cx,
                );
                assert!(v.transcript.state.seen(&input.id));
                v.run(
                    false,
                    |_, _| Ok(()),
                    move |_, _, _| completed.send(()).unwrap(),
                );
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while completion.try_recv().is_err() {
                cx.run_until_parked();
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
            let sent = worker.join().unwrap();
            let plan = sent.implementation.unwrap();
            assert_eq!(plan.goal, !legacy);
            assert_eq!(plan.content, "# Accepted");
            view.read_with(&cx, |v, cx| {
                assert!(!v.transcript.state.planning.as_ref().unwrap().enabled);
                assert_eq!(
                    v.box_text(cx),
                    newer_draft.unwrap_or(""),
                    "confirmation must clear only the submitted command revision even when the HTTP reply is lost"
                );
                assert!(v.plan_draft.attempt.is_none());
            });
            cx.run_until_parked();
        }
    }

    #[test]
    fn planning_replay_retry_errors_and_external_changes() {
        let mut cx = TestAppContext::single();
        let (client, worker) = fixture(vec![404, 403, 0, 200, 404]);
        let view = cx.new(|cx| crate::session::closed_view("machine", "session", cx));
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
        let view = cx.new(|cx| crate::session::closed_view("machine", "session", cx));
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
        let view = cx.new(|cx| crate::session::closed_view("machine", "session", cx));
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
            // this test brings the events; the real follow would race them.
            v.follow_task = ev_gui::Task::ready(());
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

    struct InspectorDraft(ev_gui::Entity<SessionView>);

    impl ev_gui::Render for InspectorDraft {
        fn render(
            &mut self,
            _: &mut ev_gui::Window,
            cx: &mut ev_gui::Context<Self>,
        ) -> impl ev_gui::IntoElement {
            self.0.read(cx).inspector_plan(&self.0).unwrap()
        }
    }

    #[ev_gui::test]
    fn inspector_draft_opens_with_keyboard_and_tracks_availability(cx: &mut TestAppContext) {
        let (client, worker) = fixture(vec![200, 200]);
        let view = cx.new(|cx| {
            let mut v = crate::session::closed_view("machine", "session", cx);
            v.client = client;
            v.transcript.state.planning = Some(ev_protocol::PlanningState {
                enabled: false,
                path: ".ev.local/plans/session.md".into(),
                proposal: None,
            });
            v.plan_draft.state = Availability::Available;
            v
        });
        let (_, cx) = cx.add_window_view(|_, cx| {
            cx.observe(&view, |_, _, cx| cx.notify()).detach();
            InspectorDraft(view.clone())
        });
        cx.update(|window, cx| {
            window.draw(cx).clear();
            window.blur();
            window.focus_next();
            window.draw(cx).clear();
        });
        crate::cards::press(cx, "enter");
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert!(v.files.visible);
        });
        for state in [
            Availability::Unchecked,
            Availability::Checking,
            Availability::Missing,
            Availability::Failed,
        ] {
            view.update(cx, |v, cx| {
                v.plan_draft.state = state;
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear());
            assert!(cx.debug_bounds("inspector-plan-draft").is_none());
            assert!(cx.debug_bounds("inspector-plan-availability").is_some());
            assert_eq!(
                cx.debug_bounds("inspector-plan-recheck").is_some(),
                state != Availability::Checking,
                "{state:?} can recover without sending a message"
            );
        }
        cx.update(|window, cx| {
            window.blur();
            window.focus_next();
            window.draw(cx).clear();
        });
        crate::cards::press(cx, "space");
        cx.run_until_parked();
        assert_eq!(worker.join().unwrap(), 2);
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("inspector-plan-draft").is_some());
        assert!(cx.debug_bounds("inspector-plan-recheck").is_none());
    }

    #[ev_gui::test]
    fn planning_input_fold_updates_cached_composer_through_goal_lifecycle(cx: &mut TestAppContext) {
        let (view, cx) =
            cx.add_window_view(|_, cx| crate::session::closed_view("machine", "session", cx));
        events(&view, cx, &["session", "planning"]);
        view.update(cx, |v, cx| {
            v.transcript.state.planning.as_mut().unwrap().enabled = true;
            v.panes.redraw_box(cx);
        });
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("composer-mode-indicator-Plan").is_some());
        for (payload, expected) in [
            (
                json!({"type":"input","input":{"id":"accepted","text":ev_protocol::IMPLEMENT_PLAN_TEXT,"mode":"steer","implementation":{"goal":true,"version":"v1","content":"# Accepted"}}}),
                "Goal",
            ),
            (
                json!({"type":"turn.start","turn_start":{"id":"work"}}),
                "Goal",
            ),
            (
                json!({"type":"message","message":{"role":"assistant","text":"implementation progress"}}),
                "Goal",
            ),
            (
                json!({"type":"turn.end","turn_end":{"id":"work","status":"done"}}),
                "Goal",
            ),
            (
                json!({"type":"goal","goal":{"id":"accepted","action":"pause"}}),
                "GoalPaused",
            ),
            (
                json!({"type":"goal","goal":{"id":"accepted","action":"resume"}}),
                "Goal",
            ),
            (
                json!({"type":"goal","goal":{"id":"accepted","action":"audit","verdict":{"verdict":"verified"}}}),
                "Compose",
            ),
            (
                json!({"type":"goal","goal":{"id":"accepted","action":"clear"}}),
                "Compose",
            ),
        ] {
            view.update(cx, |v, cx| {
                let mut event = payload;
                event["seq"] = json!(v.transcript.state.last_seq + 1);
                event["time"] = json!("2026-10-29T12:00:00Z");
                v.apply(
                    vec![Followed::Signal(ev_client::Signal::Event(Box::new(
                        serde_json::from_value(event).unwrap(),
                    )))],
                    cx,
                );
            });
            cx.update(|window, cx| window.draw(cx).clear());
            let indicator = match expected {
                "Goal" => Some("composer-mode-indicator-Goal"),
                "GoalPaused" => Some("composer-mode-indicator-GoalPaused"),
                _ => None,
            };
            assert!(cx.debug_bounds("composer-field").is_some());
            for selector in [
                "composer-mode-indicator-Plan",
                "composer-mode-indicator-Goal",
                "composer-mode-indicator-GoalPaused",
            ] {
                assert_eq!(
                    cx.debug_bounds(selector).is_some(),
                    indicator == Some(selector),
                    "{expected}: {selector}"
                );
            }
            if let Some(indicator) = indicator {
                for text in ["/plan off", "/goal", ""] {
                    view.update(cx, |v, cx| v.set_box(text, cx));
                    cx.update(|window, cx| window.draw(cx).clear());
                    assert!(cx.debug_bounds(indicator).is_some(), "{expected}: {text}");
                }
                cx.update(|window, cx| view.update(cx, |v, cx| v.start_feed_search(window, cx)));
                cx.update(|window, cx| window.draw(cx).clear());
                assert!(cx.debug_bounds("composer-mode-indicator-Search").is_some());
                view.update(cx, SessionView::cancel_feed_search);
                cx.update(|window, cx| window.draw(cx).clear());
                assert!(cx.debug_bounds(indicator).is_some());
                if view.read_with(cx, |v, _| v.last_fork_seq().is_some()) {
                    view.update(cx, |v, cx| {
                        assert!(v.open_fork_composer("temporary".into(), cx));
                    });
                    cx.update(|window, cx| window.draw(cx).clear());
                    assert!(cx.debug_bounds("fork-destination").is_some());
                    view.update(cx, SessionView::cancel_fork_composer);
                    cx.update(|window, cx| window.draw(cx).clear());
                    assert!(cx.debug_bounds(indicator).is_some());
                    view.update(cx, |v, cx| v.set_box("", cx));
                }
            }
        }
    }

    #[ev_gui::test]
    fn planning_historical_fork_is_neutral_but_recovered_parent_shows_paused_goal(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) =
            cx.add_window_view(|_, cx| crate::session::closed_view("machine", "session", cx));
        for parent in [false, true] {
            view.update(cx, |v, cx| {
                v.apply(vec![Followed::Signal(ev_client::Signal::Reset)], cx);
            });
            events(&view, cx, &["session"]);
            let mut batch = vec![];
            if parent {
                batch.push(json!({"type":"planning","planning":{"enabled":true}}));
            }
            batch.push(json!({"type":"input","input":{"id":"accepted","text":ev_protocol::IMPLEMENT_PLAN_TEXT,"mode":"steer","implementation":{"goal":true,"version":"v1","content":"# Historical"}}}));
            if parent {
                batch.push(json!({"type":"goal","goal":{"id":"accepted","action":"pause","reason":"server restarted"}}));
            }
            view.update(cx, |v, cx| {
                let first = v.transcript.state.last_seq + 1;
                let signals = batch
                    .into_iter()
                    .enumerate()
                    .map(|(index, mut value)| {
                        value["seq"] = json!(first + index as u64);
                        value["time"] = json!("2026-10-29T12:00:00Z");
                        Followed::Signal(ev_client::Signal::Event(Box::new(
                            serde_json::from_value(value).unwrap(),
                        )))
                    })
                    .collect();
                v.apply(signals, cx);
                assert_eq!(v.transcript.state.goal.is_some(), parent);
            });
            cx.update(|window, cx| window.draw(cx).clear());
            assert_eq!(
                cx.debug_bounds("composer-mode-indicator-GoalPaused")
                    .is_some(),
                parent
            );
            assert!(cx.debug_bounds("composer-mode-indicator-Goal").is_none());
            assert!(cx.debug_bounds("composer-mode-indicator-Plan").is_none());
        }
    }

    #[ev_gui::test]
    fn planning_row_keeps_actions_inside_narrow_composer(cx: &mut TestAppContext) {
        let (view, cx) =
            cx.add_window_view(|_, cx| crate::session::closed_view("machine", "session", cx));
        events(&view, cx, &["session"]);
        cx.simulate_resize(ev_gui::size(ev_gui::px(400.), ev_gui::px(820.)));
        view.update(cx, |v, _| {
            let path = format!(
                "/private/tmp/{}/.ev.local/plans/session.md",
                "workspace/".repeat(12)
            );
            v.transcript.state.planning = Some(ev_protocol::PlanningState {
                enabled: true,
                proposal: Some(ev_protocol::PlanProposal {
                    version: "v1".into(),
                }),
                path: path.clone(),
            });
            v.plan_draft.file = Some(ev_protocol::FileContent {
                path,
                content: "# Plan".into(),
                version: "v1".into(),
                git_head: None,
            });
            v.plan_draft.state = Availability::Available;
        });
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("planning-implement-goal").is_none());
        for selector in [
            "planning-document",
            "planning-implement",
            "planning-recheck",
        ] {
            let bounds = cx.debug_bounds(selector).unwrap();
            assert!(bounds.right() <= ev_gui::px(400.), "{selector}: {bounds:?}");
            assert!(
                bounds.size.width > ev_gui::px(0.),
                "{selector} must stay visible"
            );
        }
        for width in [152., 248., 400.] {
            cx.simulate_resize(ev_gui::size(ev_gui::px(width), ev_gui::px(820.)));
            cx.update(|window, cx| window.draw(cx).clear());
            let action = cx.debug_bounds("planning-implement").unwrap();
            let refresh = cx.debug_bounds("planning-recheck").unwrap();
            assert!(
                (action.center().y - refresh.center().y).abs() < ev_gui::px(0.5),
                "implementation and refresh must share a row: {action:?}, {refresh:?}"
            );
            assert!(action.right() <= refresh.left());
            assert!(action.left() >= ev_gui::px(0.) && refresh.right() <= ev_gui::px(width));
        }
        view.update(cx, |v, cx| {
            v.plan_draft.file.as_mut().unwrap().version = "v2".into();
            v.panes.redraw_box(cx);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("planning-implement").is_none());
        assert!(cx.debug_bounds("planning-implement-goal").is_none());
        for selector in ["planning-document", "planning-changed", "planning-recheck"] {
            let bounds = cx.debug_bounds(selector).unwrap();
            assert!(bounds.right() <= ev_gui::px(400.), "{selector}: {bounds:?}");
            assert!(
                bounds.size.width > ev_gui::px(0.),
                "{selector} must stay visible"
            );
        }
        view.update(cx, |v, cx| {
            v.plan_draft.file.as_mut().unwrap().version = "v1".into();
            v.panes.redraw_box(cx);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let action = cx.debug_bounds("planning-implement").unwrap();
        cx.simulate_click(action.center(), ev_gui::Modifiers::default());
        view.update(cx, |v, cx| {
            let input = v.plan_draft.attempt.clone().expect("button submits the saved plan");
            assert!(input.implementation.as_ref().unwrap().goal);
            let event = json!({"seq":v.transcript.state.last_seq + 1,"time":"2026-10-29T12:00:00Z","type":"input","input":input});
            v.apply(vec![Followed::Signal(ev_client::Signal::Event(Box::new(serde_json::from_value(event).unwrap())))], cx);
            assert!(v.transcript.state.goal.is_some());
        });
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("composer-mode-indicator-Goal").is_some());
        cx.run_until_parked();
    }

    #[ev_gui::test]
    fn planning_recheck_invalidates_cached_composer_before_response(cx: &mut TestAppContext) {
        let (client, worker) = fixture(vec![200]);
        let (view, cx) =
            cx.add_window_view(|_, cx| crate::session::closed_view("machine", "session", cx));
        view.update(cx, |v, cx| {
            v.client = client;
            v.transcript.state.planning = Some(ev_protocol::PlanningState {
                enabled: false,
                proposal: None,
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
        let (view, cx) =
            cx.add_window_view(|_, cx| crate::session::closed_view("machine", "session", cx));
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
