//! Independent continuations at persisted message boundaries.

use super::{CompanionCreated, Key, OpenSession, SessionView};
use crate::{
    cards,
    icons::{self, Icon},
    theme,
};
use ev_protocol::{Entry, Item};
use gpui::{AnyElement, Context, Entity, IntoElement, ParentElement, Styled, div, prelude::*};

/// Fork attempts: the retry identity of each boundary tried, and the one
/// in flight.
#[derive(Default)]
pub(super) struct Forking {
    targets: std::collections::HashMap<u64, String>,
    pending: Option<u64>,
    /// The transcript row under the pointer: only its message builds a
    /// fork control, so other rows pay nothing for it.
    row: Option<usize>,
}

impl Forking {
    pub(super) fn attempts(&self) -> Vec<(u64, String)> {
        self.targets
            .iter()
            .map(|(seq, target)| (*seq, target.clone()))
            .collect()
    }
    pub(super) fn restore_attempts(&mut self, attempts: &[(u64, String)]) {
        self.targets.extend(attempts.iter().cloned());
    }
}

/// How far above its row a message's controls reach.
const CONTROLS: f32 = 22.;

const TIP: &str = "Fork from here: a new conversation through this message. Files stay shared.";

impl SessionView {
    #[cfg(test)]
    pub(crate) fn set_fork_client(&mut self, client: ev_client::Client) {
        self.client = client;
    }

    /// Keeps the view, hidden or not, until its fork settles.
    pub(crate) fn has_fork_work(&self) -> bool {
        self.forking.pending.is_some() || self.aside.as_ref().is_some_and(|aside| aside.pending)
    }

    /// The last message a fork can start from, for /fork.
    pub(super) fn last_fork_seq(&self) -> Option<u64> {
        self.transcript.entries.iter().rev().find_map(|entry| {
            let Entry::Turn(turn) = entry else {
                return None;
            };
            turn.items.iter().rev().find_map(|item| match item {
                Item::User { seq, .. } | Item::Assistant { seq, .. } if *seq != 0 => Some(*seq),
                _ => None,
            })
        })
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

    /// Puts the fork control beside a card that has no copy control.
    pub(super) fn with_fork(
        &self,
        ix: usize,
        key: Key,
        card: AnyElement,
        view: &Entity<Self>,
    ) -> AnyElement {
        let Some(button) = self.fork_button(ix, key, view) else {
            return card;
        };
        div()
            .group("message")
            .flex()
            .items_start()
            .child(card)
            .child(div().ml_1().mt_1().flex_none().child(button))
            .into_any_element()
    }

    /// The fork control of a recorded top-level message in row `ix`:
    /// shown, like copy, while its message is hovered, and while its fork
    /// runs.
    pub(super) fn fork_button(
        &self,
        ix: usize,
        key: Key,
        view: &Entity<Self>,
    ) -> Option<AnyElement> {
        let seq = self.fork_seq(key)?;
        let pending = self.forking.pending == Some(seq);
        if !pending && self.forking.row != Some(ix) {
            return None;
        }
        let view = view.clone();
        Some(
            div()
                .id(cards::hashed("fork", key))
                .p_1()
                .rounded_md()
                .cursor_pointer()
                .when(!pending, |b| {
                    b.opacity(0.).group_hover("message", |b| b.opacity(1.))
                })
                .hover(|b| b.opacity(1.).bg(theme::hover()))
                .tooltip(|_, cx| cx.new(|_| cards::Tip(TIP)).into())
                .on_mouse_down(gpui::MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(move |_, _, cx| view.update(cx, |v, cx| v.fork_from(seq, cx)))
                .child(icons::icon(
                    if pending { Icon::Loader } else { Icon::GitFork },
                    13.,
                    theme::faint(),
                ))
                .into_any_element(),
        )
    }

    #[cfg(test)]
    pub(super) fn forking_row(&self) -> Option<usize> {
        self.forking.row
    }

    /// Notes the row under the pointer at `y`, keeping the hovered row
    /// while the pointer moves up to its controls.
    pub(super) fn point_fork(&mut self, y: Option<gpui::Pixels>, cx: &mut Context<Self>) {
        let row = y.and_then(|y| self.fork_row_at(y));
        if row != self.forking.row {
            self.forking.row = row;
            self.panes.redraw_transcript(cx);
        }
    }

    fn fork_row_at(&self, y: gpui::Pixels) -> Option<usize> {
        let reach = gpui::px(CONTROLS);
        let kept = self.forking.row.filter(|&ix| {
            self.list
                .bounds_for_item(ix)
                .is_some_and(|b| b.top() - reach <= y && y < b.bottom())
        });
        if kept.is_some() {
            return kept;
        }
        let first = self.list.logical_scroll_top().item_ix;
        (first..self.list.item_count())
            .map_while(|ix| Some((ix, self.list.bounds_for_item(ix)?)))
            .take_while(|(_, b)| b.top() <= y)
            .find(|(_, b)| y < b.bottom())
            .map(|(ix, _)| ix)
    }

    pub(crate) fn fork_from(&mut self, seq: u64, cx: &mut Context<Self>) {
        if self.forking.pending.is_some() {
            return;
        }
        // an uncertain failure retries with the same id, which the server
        // answers with the fork it may have made.
        let target = self
            .forking
            .targets
            .entry(seq)
            .or_insert_with(ev_client::new_input_id)
            .clone();
        self.forking.pending = Some(seq);
        self.notice = None;
        let durable = self.mutation_barrier(cx);
        let (client, source) = (self.client.clone(), self.id.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if let Some(durable) = durable {
                        durable
                            .recv()
                            .map_err(|_| {
                                ForkError::NotSaved("Workbench writer disconnected".into())
                            })?
                            .map_err(ForkError::NotSaved)?;
                    }
                    fork(&client, &source, &target, seq)
                })
                .await;
            let _ = this.update(cx, |view, cx| view.forked(seq, result, cx));
        })
        .detach();
    }

    fn forked(&mut self, seq: u64, result: Result<String, ForkError>, cx: &mut Context<Self>) {
        self.forking.pending = None;
        match result {
            Ok(session) => {
                self.forking.targets.remove(&seq);
                cx.emit(CompanionCreated {
                    session: OpenSession {
                        machine: self.machine.clone(),
                        session,
                    },
                    dock: false,
                });
            }
            Err(ForkError::NotSaved(error)) => {
                self.notice = Some(format!(
                    "Could not save fork retry identity: {error}. The original is unchanged; retry after restoration is available."
                ));
            }
            Err(ForkError::Old) => {
                self.forking.targets.remove(&seq);
                self.notice = Some("Update ev on this machine to fork conversations.".into());
            }
            Err(ForkError::Failed(err)) => {
                self.notice = Some(format!(
                    "Could not fork: {err}. Fork again to retry; the original is unchanged."
                ));
            }
        }
        cx.emit(super::ForkSettled(self.notice.clone()));
        cx.notify();
    }
}

enum ForkError {
    /// The server predates forks.
    Old,
    NotSaved(String),
    Failed(ev_client::Error),
}

fn fork(
    client: &ev_client::Client,
    source: &str,
    target: &str,
    seq: u64,
) -> Result<String, ForkError> {
    let info = client.info().map_err(ForkError::Failed)?;
    if !info.capabilities.iter().any(|c| c == "session-fork") {
        return Err(ForkError::Old);
    }
    client
        .fork(source, target, seq)
        .map(|info| info.id)
        .map_err(ForkError::Failed)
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

    #[test]
    fn only_the_hovered_recorded_top_level_message_offers_a_fork() {
        let mut cx = TestAppContext::single();
        let view = view(&mut cx, crate::bench_client());
        view.update(&mut cx, |v, _| {
            v.transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(1, 1));
            // only the row under the pointer builds one.
            assert!(v.fork_button(3, Key::top(0, 0), &view).is_none());
            v.forking.row = Some(3);
            assert!(v.fork_button(3, Key::top(0, 0), &view).is_some());
            assert!(v.fork_button(3, Key::top(0, 2), &view).is_some());
            assert!(v.fork_button(4, Key::top(0, 2), &view).is_none());
            assert!(v.fork_button(3, Key::top(0, 1), &view).is_none());
            assert!(v.fork_button(3, Key::child((0, 1), 0, 0), &view).is_none());
            // a running fork keeps its control wherever the pointer is.
            v.forking.row = None;
            v.forking.pending = Some(7);
            assert!(v.fork_button(9, Key::top(0, 2), &view).is_some());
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
                |opened: &mut Vec<OpenSession>, _, event: &CompanionCreated, _| {
                    assert!(!event.dock, "forks still open beside their source");
                    opened.push(event.session.clone());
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
