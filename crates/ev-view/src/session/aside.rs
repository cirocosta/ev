//! Recorded tool-free companions use ordinary followed session surfaces.
use super::{CompanionCreated, OpenSession, SessionView};
use crate::theme;
use gpui::{AnyElement, Context, Entity, IntoElement, ParentElement, Styled, div, prelude::*};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Attempt {
    pub target: String,
    pub input: String,
    pub seq: u64,
    pub question: String,
}

pub(super) struct Aside {
    pub attempt: Attempt,
    pub pending: bool,
    error: Option<String>,
}

impl SessionView {
    pub(super) fn mutation_barrier(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<std::sync::mpsc::Receiver<Result<(), String>>> {
        if !self.presentation.managed {
            return None;
        }
        let (send, receive) = std::sync::mpsc::channel();
        cx.emit(super::PersistMutation(send));
        Some(receive)
    }

    pub(crate) fn is_recorded_aside(&self) -> bool {
        self.transcript.state.session.aside.is_some()
    }

    pub(super) fn ask_aside(
        &mut self,
        question: String,
        draft: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        if self.aside.as_ref().is_some_and(|aside| aside.pending) {
            self.notice =
                Some("A recorded aside is still being created. Wait before retrying.".into());
            return;
        }
        let Some(seq) = self.last_fork_seq().or_else(|| {
            self.aside_attempts
                .iter()
                .find(|attempt| attempt.question == question)
                .map(|attempt| attempt.seq)
        }) else {
            self.notice = Some("Send a message before opening a recorded aside.".into());
            return;
        };
        let attempt = self
            .aside
            .as_ref()
            .filter(|aside| aside.attempt.question == question)
            .map(|aside| &aside.attempt)
            .or_else(|| {
                self.aside_attempts
                    .iter()
                    .find(|attempt| attempt.question == question)
            })
            .map_or_else(
                || Attempt {
                    target: ev_client::new_input_id(),
                    input: ev_client::new_input_id(),
                    seq,
                    question,
                },
                Clone::clone,
            );
        if !self
            .aside_attempts
            .iter()
            .any(|saved| saved.target == attempt.target)
        {
            self.aside_attempts.push(attempt.clone());
        }
        self.notice = None;
        if draft.is_some() {
            self.submitting = draft;
        }
        self.aside = Some(Aside {
            attempt: attempt.clone(),
            pending: true,
            error: None,
        });
        let target = attempt.target.clone();
        let durable = self.mutation_barrier(cx);
        let (client, source) = (self.client.clone(), self.id.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move {
                if let Some(durable) = durable { durable.recv().map_err(|_| "Workbench writer disconnected before saving the request identity.".to_string())??; }
                let info = client.info().map_err(|error| error.to_string())?;
                if !info.capabilities.iter().any(|cap| cap == "recorded-asides") { return Err("Update ev on this machine: recorded-asides capability is required. No tool-enabled fork was created.".to_string()); }
                client.aside(&source, &attempt.target, attempt.seq, &attempt.input, &attempt.question).map_err(|error| error.to_string())
            }).await;
            let _ = this.update(cx, |view, cx| {
                view.finish_draft(draft, result.is_ok(), cx);
                match result {
                    Ok(info) => {
                        view.aside_attempts.retain(|attempt| attempt.target != target);
                        view.aside = None;
                        cx.emit(CompanionCreated { session: OpenSession { machine: view.machine.clone(), session: info.id }, dock: true });
                    }
                    Err(error) => {
                        if let Some(aside) = &mut view.aside { aside.pending = false; aside.error = Some(error.clone()); }
                        view.notice = Some(format!("Could not create recorded aside: {error}. Repeat /btw with the same question to reconcile and retry."));
                    }
                }
                cx.emit(super::ForkSettled(view.notice.clone()));
                cx.notify();
            });
        }).detach();
    }

    pub(crate) fn restore_aside_attempt(&mut self, attempt: Attempt) {
        if !self
            .aside_attempts
            .iter()
            .any(|saved| saved.target == attempt.target)
        {
            self.aside_attempts.push(attempt.clone());
        }
        self.aside = Some(Aside { attempt, pending: false, error: Some("Creation was interrupted. Repeat /btw with the same question to reconcile; it will not be sent automatically.".into()) });
    }

    pub(super) fn aside_card(
        &self,
        view: &Entity<Self>,
        _: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.aside.is_none() && !self.aside_attempts.is_empty() {
            return Some(div().mx_2().mb_2().p_3().text_sm().text_color(theme::muted()).child("Earlier aside creation needs reconciliation. Retry explicitly; nothing is sent automatically.").children(self.aside_attempts.iter().map(|attempt| { let retry = view.clone(); let question = attempt.question.clone(); div().id(crate::cards::hashed("retry-earlier-aside", &attempt.target)).cursor_pointer().child(format!("Retry: {}", attempt.question)).on_click(move |_, _, cx| retry.update(cx, |view, cx| view.ask_aside(question.clone(), None, cx))) })).into_any_element());
        }
        let aside = self.aside.as_ref()?;
        let retry = view.clone();
        let question = aside.attempt.question.clone();
        Some(
            div()
                .debug_selector(|| "aside".into())
                .mx_2()
                .mb_2()
                .p_3()
                .text_sm()
                .text_color(theme::muted())
                .child(div().child(aside.attempt.question.clone()))
                .when(!aside.pending, |card| {
                    card.child(
                        div()
                            .id("retry-recorded-aside")
                            .cursor_pointer()
                            .child("Retry recorded aside")
                            .on_click(move |_, _, cx| {
                                retry.update(cx, |view, cx| {
                                    view.ask_aside(question.clone(), None, cx);
                                });
                            }),
                    )
                })
                .child(if aside.pending {
                    "Creating recorded tool-free aside...".to_string()
                } else {
                    aside.error.clone().unwrap_or_default()
                })
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};

    #[gpui::test]
    fn standalone_workbench_keeps_the_mutation_barrier(cx: &mut TestAppContext) {
        let view = cx.new(|cx| {
            let (_, rx) = async_channel::unbounded();
            SessionView::with_feed(
                "m".into(),
                "s".into(),
                crate::bench_client(),
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        view.update(cx, |view, cx| {
            assert!(view.mutation_barrier(cx).is_none());
            view.workbench_mode(true, cx);
            view.surface_mode(false, true, cx);
            assert!(
                view.mutation_barrier(cx).is_some(),
                "standalone layout must still save request identities before network mutations"
            );
        });
    }

    #[test]
    fn recorded_aside_retries_exact_identity_and_never_uses_transient_or_fork_routes() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = ev_client::Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "viewer",
        );
        let worker = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for index in 0..4 {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                    .unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                requests.push((request, body));
                let (status, body) = match index {
                    0 | 2 => (200, r#"{"api":6,"capabilities":["recorded-asides"]}"#),
                    1 => (502, r#"{"error":"uncertain creation","code":"network"}"#),
                    _ => (
                        200,
                        r#"{"id":"aside","cwd":"","aside":{"policy":"v1","request_hash":"hash","display_cwd":"/tmp"},"status":"idle","updated":"2026-10-19T00:00:00Z"}"#,
                    ),
                };
                write!(
                    stream,
                    "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            requests
        });
        let mut cx = TestAppContext::single();
        let view = cx.new(|cx| {
            let (_, rx) = async_channel::unbounded();
            SessionView::with_feed(
                "m".into(),
                "source".into(),
                crate::bench_client(),
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        view.update(&mut cx, |view, cx| {
            view.set_fork_client(client);
            for (index, mut value) in [
                serde_json::json!({"type":"session","session":{"id":"source","cwd":"/tmp"}}),
                serde_json::json!({"type":"turn.start","turn_start":{"id":"turn"}}),
                serde_json::json!({"type":"message","message":{"role":"user","text":"context"}}),
            ]
            .into_iter()
            .enumerate()
            {
                value["seq"] = (index + 1).into();
                value["time"] = "2026-10-19T00:00:00Z".into();
                view.apply_workbench_event(serde_json::from_value(value).unwrap(), cx);
            }
            view.prefill("/btw why?", cx);
            let revision = view.editor.read(cx).draft_snapshot().unwrap().0;
            view.ask_aside("why?".into(), Some(revision), cx);
            assert_eq!(view.submitting, Some(revision));
            view.ask_aside("duplicate".into(), None, cx);
        });
        cx.run_until_parked();
        let attempt = view.read_with(&cx, |view, cx| {
            assert!(!view.aside.as_ref().unwrap().pending);
            assert!(view.submitting.is_none());
            assert_eq!(view.box_text(cx), "/btw why?");
            view.aside.as_ref().unwrap().attempt.clone()
        });
        view.update(&mut cx, |view, cx| {
            let revision = view.editor.read(cx).draft_snapshot().unwrap().0;
            view.ask_aside("why?".into(), Some(revision), cx);
            view.prefill("new text while creating", cx);
            assert_eq!(view.aside.as_ref().unwrap().attempt, attempt);
        });
        cx.run_until_parked();
        let requests = worker.join().unwrap();
        assert_eq!(requests[1].0, "POST /v1/sessions/source/aside HTTP/1.1\r\n");
        assert_eq!(requests[1], requests[3]);
        view.read_with(&cx, |view, cx| {
            assert!(view.aside.is_none());
            assert!(view.submitting.is_none());
            assert_eq!(view.box_text(cx), "new text while creating");
        });
    }
}
