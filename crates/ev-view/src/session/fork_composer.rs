//! A fork is a destination of the existing composer, not a second editor.
use super::{CompanionCreated, OpenSession, SessionView};
use crate::{
    icons::{self, Icon},
    theme,
};
use gpui::{AnyElement, Context, Entity, IntoElement, ParentElement, Styled, div, prelude::*};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Saved {
    pub seq: u64,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<ev_protocol::Attachment>,
    pub identity: Option<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
}

pub(super) struct Composer {
    saved: Saved,
    pending: bool,
    error: Option<String>,
}

fn tab_navigation(event: &gpui::KeyDownEvent, window: &mut gpui::Window, cx: &mut gpui::App) {
    if event.keystroke.key == "tab" {
        if event.keystroke.modifiers.shift {
            window.focus_prev();
        } else {
            window.focus_next();
        }
        cx.stop_propagation();
    }
}

impl SessionView {
    pub(super) fn open_fork_composer(&mut self, prompt: String, cx: &mut Context<Self>) -> bool {
        if self.fork_composer.is_some() {
            self.notice = Some("Finish the current fork or exit fork mode first.".into());
            return false;
        }
        if self.draft_count() != 0 {
            self.notice = Some(
                "Remove review comments before forking. They remain with this session.".into(),
            );
            return false;
        }
        let Some(seq) = self.last_fork_seq() else {
            self.notice = Some("Nothing to fork from yet".into());
            return false;
        };
        self.restore_fork_composer(
            Saved {
                seq,
                prompt: prompt.clone(),
                attachments: Vec::new(),
                identity: None,
                draft: Some(prompt),
            },
            cx,
        );
        let prompt = self.fork_composer.as_ref().unwrap().saved.prompt.clone();
        self.set_box(&prompt, cx);
        self.refocus = super::naming::Refocus::Box;
        true
    }

    pub(crate) fn restore_fork_composer(&mut self, saved: Saved, cx: &mut Context<Self>) {
        let error = saved.identity.as_ref().map(|_| "Creation was interrupted. Retry the saved fork explicitly; nothing is sent automatically.".into());
        self.fork_composer = Some(Composer {
            saved,
            pending: false,
            error,
        });
        self.slash = super::composing::Slash::default();
        self.confirm = None;
        self.sync_placeholder(cx);
        cx.notify();
    }

    pub(crate) fn capture_fork_composer(&self, cx: &gpui::App) -> Option<Saved> {
        self.fork_composer.as_ref().map(|composer| {
            let mut saved = composer.saved.clone();
            let draft = self.editor.read(cx).text().to_string();
            if saved.identity.is_none() {
                saved.prompt.clone_from(&draft);
            }
            saved.draft = Some(draft);
            saved
        })
    }

    pub(super) fn cancel_fork_composer(&mut self, cx: &mut Context<Self>) {
        if self.fork_composer_pending() {
            return;
        }
        // removing the destination never discards an uncertain creation or the draft.
        if let Some(saved) = self.capture_fork_composer(cx)
            && saved.identity.is_some()
            && !self.fork_recoveries.contains(&saved)
        {
            self.fork_recoveries.push(saved);
        }
        self.fork_composer = None;
        self.suggest(cx);
        self.sync_placeholder(cx);
        self.refocus = super::naming::Refocus::Box;
        cx.notify();
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one attempt owns immutable persistence, submission, and draft settlement"
    )]
    pub(super) fn create_composed_fork(&mut self, cx: &mut Context<Self>) {
        if self.reviewing.composing.is_some() {
            return;
        }
        let retry = self
            .fork_composer
            .as_ref()
            .is_some_and(|composer| composer.saved.identity.is_some());
        let attachments = if retry {
            None
        } else {
            if self.draft_count() != 0 {
                self.notice =
                    Some("Remove review comments before forking. They have not been sent.".into());
                cx.notify();
                return;
            }
            match self.attaching.ready() {
                Ok(attachments) => Some(attachments),
                Err(why) => {
                    self.notice = Some(why);
                    cx.notify();
                    return;
                }
            }
        };
        let Some(composer) = self
            .fork_composer
            .as_mut()
            .filter(|composer| !composer.pending)
        else {
            return;
        };
        let Some((revision, text)) = self.editor.read(cx).draft_snapshot() else {
            return;
        };
        if !retry && text.trim().len() > 1 << 20 {
            composer.error = Some("Shorten the prompt to at most 1 MiB before creating the fork. Nothing has been sent.".into());
            cx.notify();
            return;
        }
        if !retry {
            composer.saved.prompt = text.trim().to_string();
            composer.saved.attachments = attachments.unwrap_or_default();
            composer.saved.identity = Some((ev_client::new_input_id(), ev_client::new_input_id()));
        }
        // edits made after an uncertain send remain a draft; retry only the frozen payload.
        let accepted_revision = (text.trim() == composer.saved.prompt).then_some(revision);
        composer.pending = true;
        composer.error = None;
        let saved = composer.saved.clone();
        let accepted_attachments: Vec<_> = self
            .attaching
            .pending
            .iter()
            .filter_map(|pending| {
                if let super::attaching::Upload::Ready(attachment) = &pending.state
                    && saved.attachments.contains(attachment)
                {
                    Some((pending.key, attachment.clone()))
                } else {
                    None
                }
            })
            .collect();
        let directory = self.forking.directory.clone();
        let (target, input) = saved
            .identity
            .clone()
            .expect("fork identity allocated above");
        let recovery = self.forking.recovering.contains(&target);
        let retry_target = target.clone();
        let mut intent = crate::fork_intents::Intent::new(
            self.machine.clone(),
            self.id.clone(),
            saved.seq,
            target,
            Some(input),
            saved.prompt.clone(),
        );
        intent.attachments.clone_from(&saved.attachments);
        let (client, source) = (self.client.clone(), self.id.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let prepared = cx.background_executor().spawn(async move {
                let directory = directory.ok_or_else(|| CreationFailure::before("Local fork recovery directory is unavailable. Check EV_STATE; your prompt has not been sent"))?;
                if recovery { crate::fork_intents::Attempt::resume(&directory, &intent) } else { crate::fork_intents::Attempt::begin(&directory, &intent) }
                    .map_err(|error| if recovery && error.kind() == std::io::ErrorKind::NotFound {
                        CreationFailure { missing: true, ..CreationFailure::before("This request is no longer pending. It may have completed in another viewer. Review the prompt before creating a new fork") }
                    } else {
                        CreationFailure::uncertain(format!("Could not save the fork request under {}: {error}. Check disk space and write permissions. Your prompt has not been sent", directory.display()))
                    })
            }).await;
            let result = match prepared {
                Ok(attempt) => {
                    if this.update(cx, |view, cx| view.fork_intent_persisted(&retry_target, cx)).is_err() { return; }
                    cx.background_executor().spawn(async move {
                        match create(&client, &source, &saved, retry) {
                            Ok(session) => {
                                attempt.finish().map_err(|error| CreationFailure::uncertain(format!("The fork was created, but its recovery record could not be cleared: {error}. Retry opens the same fork")))?;
                                Ok(session)
                            }
                            Err(error) if error.refused && !retry => {
                                attempt.finish().map_err(|cleanup| CreationFailure::uncertain(format!("{}. Could not clear the refused fork request: {cleanup}", error.message)))?;
                                Err(error)
                            }
                            Err(error) => Err(error),
                        }
                    }).await
                }
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(session) => {
                        view.forget_fork_identity(&retry_target);
                        view.fork_composer = None;
                        view.finish_draft(accepted_revision, true, cx);
                        view.attaching.pending.retain(|pending| !matches!(&pending.state, super::attaching::Upload::Ready(attachment) if accepted_attachments.iter().any(|(key, sent)| *key == pending.key && sent == attachment)));
                        view.sync_placeholder(cx);
                        view.suggest(cx);
                        cx.emit(CompanionCreated {
                            session: OpenSession {
                                machine: view.machine.clone(),
                                session,
                            },
                            dock: true,
                        });
                    }
                    Err(error) => {
                        if error.missing || (error.refused && !retry) { view.forget_fork_identity(&retry_target); }
                        if let Some(composer) = &mut view.fork_composer {
                            composer.pending = false;
                            // a later refusal cannot disprove an earlier lost response.
                            if (!retry && !error.uncertain) || error.missing {
                                composer.saved.identity = None;
                                composer.error = Some(error.message);
                            } else {
                                composer.error = Some(format!(
                                    "{}. Retry sends the original prompt; edits remain unsent.",
                                    error.message
                                ));
                            }
                        }
                    }
                }
                cx.emit(super::ForkSettled(None));
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn fork_destination(&self, view: &Entity<Self>) -> Option<AnyElement> {
        let composer = self.fork_composer.as_ref()?;
        let cancel = view.clone();
        Some(div().id("fork-destination").debug_selector(|| "fork-destination".into()).tab_index(0)
            .flex_none().flex().items_center().gap_1p5().py_1()
            .text_color(theme::accent()).text_xs()
            .tooltip(|_, cx| cx.new(|_| crate::cards::Tip("Send creates a new fork from the recorded message; files stay shared. Exit fork mode to return to this session.")).into())
            .child(icons::icon(if composer.pending { Icon::Loader } else { Icon::GitFork }, 13., theme::accent()))
            .child("Fork mode")
            .when(!composer.pending, |chip| chip.cursor_pointer()
                .child(icons::icon(Icon::X, 11., theme::accent()))
                .on_click(move |_, _, cx| { cancel.update(cx, SessionView::cancel_fork_composer); }))
            .on_key_down(|event, window, cx| {
                if event.keystroke.key == "tab" { if event.keystroke.modifiers.shift { window.focus_prev(); } else { window.focus_next(); } cx.stop_propagation(); }
            }).into_any_element())
    }

    pub(super) fn fork_status(&self, view: &Entity<Self>) -> Option<AnyElement> {
        if self
            .fork_composer
            .as_ref()
            .is_none_or(|composer| composer.error.is_none() && composer.saved.identity.is_none())
            && self.fork_recoveries.is_empty()
        {
            return None;
        }
        let target = self
            .fork_composer
            .as_ref()
            .and_then(|composer| composer.saved.identity.as_ref());
        let open = view.clone();
        Some(
            div()
                .min_w_0()
                .text_xs()
                .text_color(theme::muted())
                .children(
                    self.fork_composer
                        .as_ref()
                        .and_then(|composer| composer.error.clone())
                        .map(|error| div().mb_1().text_color(theme::accent()).child(error)),
                )
                .children(target.map(|(target, _)| {
                    let target = target.clone();
                    div()
                        .id("open-fork-target")
                        .debug_selector(|| "open-fork-target".into())
                        .tab_index(0)
                        .on_key_down(tab_navigation)
                        .cursor_pointer()
                        .child("Open target session")
                        .on_click(move |_, _, cx| {
                            open.update(cx, |view, cx| {
                                cx.emit(OpenSession {
                                    machine: view.machine.clone(),
                                    session: target.clone(),
                                });
                            });
                        })
                }))
                .children(
                    self.fork_recoveries
                        .iter()
                        .enumerate()
                        .map(|(index, saved)| {
                            let resume = view.clone();
                            div()
                                .id(crate::cards::hashed("saved-fork", index))
                                .debug_selector(move || format!("saved-fork-{index}"))
                                .tab_index(0)
                                .on_key_down(tab_navigation)
                                .truncate()
                                .cursor_pointer()
                                .child(format!(
                                    "Resume saved fork: {}",
                                    if saved.prompt.is_empty() {
                                        "No first prompt"
                                    } else {
                                        &saved.prompt
                                    }
                                ))
                                .on_click(move |_, _, cx| {
                                    resume.update(cx, |view, cx| {
                                        view.resume_fork_composer(index, cx);
                                    });
                                })
                        }),
                )
                .into_any_element(),
        )
    }

    pub(crate) fn resume_fork_composer(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.fork_composer_pending() || index >= self.fork_recoveries.len() {
            return;
        }
        let saved = self.fork_recoveries.remove(index);
        if let Some(current) = self.capture_fork_composer(cx)
            && current != saved
            && !self.fork_recoveries.contains(&current)
        {
            self.fork_recoveries.push(current);
        } else if self.fork_composer.is_none() && !self.editor.read(cx).text().is_empty() {
            // a normal draft stays visible rather than being overwritten by recovery.
            self.fork_recoveries.insert(index, saved);
            self.notice =
                Some("Clear or send the current draft before resuming the saved fork.".into());
            cx.notify();
            return;
        }
        let text = saved.draft.as_deref().unwrap_or(&saved.prompt).to_string();
        self.restore_fork_composer(saved, cx);
        self.set_box(&text, cx);
        self.refocus = super::naming::Refocus::Box;
    }

    pub(super) fn fork_submit_label(&self) -> Option<&'static str> {
        self.fork_composer.as_ref().map(|composer| {
            if composer.pending {
                "Creating fork…"
            } else if composer.saved.identity.is_some() {
                "Retry saved fork"
            } else {
                "Create fork"
            }
        })
    }
    pub(super) fn fork_composer_pending(&self) -> bool {
        self.fork_composer
            .as_ref()
            .is_some_and(|composer| composer.pending)
    }
}

#[derive(Debug)]
struct CreationFailure {
    message: String,
    uncertain: bool,
    /// this request was refused; earlier attempts may still have succeeded.
    refused: bool,
    missing: bool,
}
impl CreationFailure {
    fn before(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            uncertain: false,
            refused: false,
            missing: false,
        }
    }
    fn uncertain(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            uncertain: true,
            refused: false,
            missing: false,
        }
    }
}

fn create(
    client: &ev_client::Client,
    source: &str,
    saved: &Saved,
    retry: bool,
) -> Result<String, CreationFailure> {
    let (target, input) = saved
        .identity
        .as_ref()
        .ok_or_else(|| CreationFailure::before("Missing fork identity"))?;
    let fork = client.fork(source, target, saved.seq).map_err(|error| {
        match error.code() {
            // a stopping server also says closed, so only these prove that
            // no earlier try made the fork.
            Some("invalid" | "not_found" | "forbidden") => CreationFailure {
                refused: true,
                ..CreationFailure::before(error.to_string())
            },
            _ => CreationFailure::uncertain(error.to_string()),
        }
    })?;
    if fork.id != *target {
        return Err(CreationFailure::uncertain(
            "Server returned a different session instead of the requested ordinary fork",
        ));
    }
    for attachment in &saved.attachments {
        // an accepted upload outlives the origin, even when its response was lost.
        if retry && client.blob(target, &attachment.reference).is_ok() {
            continue;
        }
        let bytes = client
            .blob(source, &attachment.reference)
            .map_err(|error| CreationFailure::uncertain(error.to_string()))?;
        client
            .upload(target, &attachment.mime, &bytes, &mut |_| {})
            .map_err(|error| CreationFailure::uncertain(error.to_string()))?;
    }
    if !saved.prompt.is_empty() || !saved.attachments.is_empty() {
        // an unclaimed fork accepts input. a retry already accepted by the
        // server also succeeds without taking control from another viewer.
        client
            .submit(
                target,
                &ev_protocol::Input {
                    id: input.clone(),
                    text: saved.prompt.clone(),
                    attachments: saved.attachments.clone(),
                    mode: ev_protocol::QUEUE.into(),
                    ..Default::default()
                },
            )
            .map_err(|error| CreationFailure::uncertain(error.to_string()))?;
    }
    Ok(target.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, px};
    use serde_json::{Value, json};
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};

    fn make_view(cx: &mut Context<SessionView>) -> SessionView {
        let (_, rx) = async_channel::unbounded();
        let mut view = SessionView::with_feed(
            "m".into(),
            "source".into(),
            crate::bench_client(),
            crate::subagent::Clients::default(),
            rx,
            cx,
        );
        view.transcript =
            ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(1, 1));
        view
    }
    fn view(cx: &mut TestAppContext) -> Entity<SessionView> {
        cx.new(make_view)
    }

    // each exchange is bounded, including a missing request after a regression.
    fn server(
        statuses: Vec<u16>,
    ) -> (
        ev_client::Client,
        std::thread::JoinHandle<Vec<(String, Value)>>,
    ) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = ev_client::Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "viewer",
        );
        let worker = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for status in statuses {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                && std::time::Instant::now() < deadline =>
                        {
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                        Err(error) => panic!("missing request: {error}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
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
                }
                let mut bytes = vec![0; length];
                reader.read_exact(&mut bytes).unwrap();
                let input: Value = if bytes.is_empty() {
                    Value::Null
                } else if request.contains("/blobs ") {
                    Value::String(String::from_utf8(bytes).unwrap())
                } else {
                    serde_json::from_slice(&bytes).unwrap()
                };
                let body = if status != 200 {
                    json!({"error":"creation refused", "code":if status == 400 { "invalid" } else if status == 403 { "forbidden" } else if status == 410 { "closed" } else { "network" }}).to_string()
                } else if request.contains("/fork ") {
                    json!({"id":input["id"],"cwd":"/tmp","status":"idle","updated":"2026-10-23T12:00:00Z"}).to_string()
                } else if request.starts_with("GET ") {
                    "image bytes".into()
                } else if request.contains("/blobs ") {
                    serde_json::to_string(&attachment()).unwrap()
                } else {
                    json!({}).to_string()
                };
                requests.push((request, input));
                write!(stream, "HTTP/1.1 {status} Result\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
            requests
        });
        (client, worker)
    }

    #[gpui::test]
    fn command_opens_editable_composer_and_freezes_the_boundary(cx: &mut TestAppContext) {
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.prefill("/fork explain this", cx);
            view.command(
                crate::commands::Command::Fork,
                Some("explain this".into()),
                cx,
            );
            assert_eq!(view.box_text(cx), "explain this");
            let seq = view.last_fork_seq().unwrap();
            let composer = view.fork_composer.as_ref().unwrap();
            assert_eq!(composer.saved.seq, seq);
            assert_eq!(view.editor.read(cx).text(), "explain this");
            assert!(composer.saved.identity.is_none());
            assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
            view.editor
                .update(cx, |editor, cx| editor.set_text("edited\nfirst prompt", cx));
            let saved = view.capture_local(cx).0.fork_composer.unwrap();
            assert_eq!(saved.prompt, "edited\nfirst prompt");
            view.fork_from_for_test_advance();
            assert_eq!(view.capture_fork_composer(cx).unwrap().seq, seq);
            view.cancel_fork_composer(cx);
            assert!(view.fork_composer.is_none());
            view.open_fork_composer(String::new(), cx);
            assert_eq!(view.capture_fork_composer(cx).unwrap().prompt, "");
            view.attaching
                .restore_interrupted(&["Unfinished screenshot".into()]);
            view.create_composed_fork(cx);
            assert!(view.capture_fork_composer(cx).unwrap().identity.is_none());
            assert!(
                view.notice
                    .as_ref()
                    .is_some_and(|notice| notice.contains("did not upload"))
            );
        });
    }

    fn attachment() -> ev_protocol::Attachment {
        ev_protocol::Attachment {
            reference: "a".repeat(64),
            name: "Screenshot 1".into(),
            mime: "image/png".into(),
            size: 11,
            width: 1,
            height: 1,
        }
    }

    #[test]
    fn attachment_only_fork_transfers_and_retries_the_frozen_input() {
        for failed_step in 0..4 {
            let mut statuses = vec![200; failed_step];
            statuses.push(502);
            statuses.extend(if failed_step == 3 {
                vec![200, 200, 200]
            } else {
                vec![200, 404, 200, 200, 200]
            });
            let (client, worker) = server(statuses);
            let saved = Saved {
                seq: 7,
                prompt: String::new(),
                attachments: vec![attachment()],
                identity: Some(("target".into(), "input".into())),
                draft: None,
            };
            assert!(create(&client, "source", &saved, false).is_err());
            let restored: Saved =
                serde_json::from_value(serde_json::to_value(&saved).unwrap()).unwrap();
            assert_eq!(
                create(&client, "source", &restored, true).unwrap(),
                "target"
            );
            let requests = worker.join().unwrap();
            let retry = &requests[failed_step + 1..];
            assert!(retry[0].0.contains("/source/fork "));
            assert!(
                retry[1]
                    .0
                    .contains(&format!("/target/blobs/{} ", attachment().reference))
            );
            if failed_step == 3 {
                assert_eq!(retry.len(), 3, "accepted uploads need no surviving origin");
                assert_eq!(requests[3], retry[2]);
            } else {
                assert!(
                    retry[2]
                        .0
                        .contains(&format!("/source/blobs/{} ", attachment().reference))
                );
                assert!(retry[3].0.contains("/target/blobs "));
                assert_eq!(retry[3].1, "image bytes");
            }
            let input = retry.last().unwrap();
            assert!(input.0.contains("/target/inputs "));
            assert_eq!(input.1["attachments"], json!([attachment()]));
            assert_eq!(input.1["text"], "");
            assert_eq!(input.1["id"], "input");
        }
    }

    #[gpui::test]
    fn fork_accepts_ready_attachments_and_preserves_later_draft_images(cx: &mut TestAppContext) {
        let (client, worker) = server(vec![200, 200, 200, 502, 200, 200, 200]);
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.set_fork_client(client);
            view.attaching.restore(&[attachment()]);
            assert!(view.open_fork_composer("with image".into(), cx));
            view.create_composed_fork(cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert_eq!(
                view.capture_fork_composer(cx).unwrap().attachments,
                vec![attachment()]
            );
            view.attaching.pending.clear();
            let mut later = attachment();
            later.name = "Later image".into();
            view.attaching.restore(&[later.clone()]);
            view.attaching
                .restore_interrupted(&["Still uploading".into()]);
            view.prefill("later draft", cx);
            view.create_composed_fork(cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert!(view.fork_composer.is_none());
            assert_eq!(view.box_text(cx), "later draft");
            assert_eq!(view.attaching.pending.len(), 2);
        });
        let requests = worker.join().unwrap();
        assert_eq!(requests[3], requests[6]);
    }

    #[test]
    fn empty_fork_neither_claims_nor_submits() {
        let (client, worker) = server(vec![200]);
        let saved = Saved {
            seq: 7,
            prompt: String::new(),
            attachments: Vec::new(),
            identity: Some(("target".into(), "input".into())),
            draft: None,
        };
        assert_eq!(create(&client, "source", &saved, false).unwrap(), "target");
        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].1, json!({"id":"target","seq":7}));
    }

    #[test]
    fn partial_success_retries_the_exact_fork_and_prompt_after_restore() {
        // failure during fork publication or first-input acceptance.
        for failed_step in 0..=1 {
            let mut statuses = vec![200; failed_step];
            statuses.push(502);
            statuses.extend([200; 2]);
            let (client, worker) = server(statuses);
            let saved = Saved {
                seq: 7,
                prompt: "original prompt".into(),
                attachments: Vec::new(),
                identity: Some(("target".into(), "input".into())),
                draft: None,
            };
            assert!(create(&client, "source", &saved, false).is_err());
            let restored: Saved =
                serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
            assert_eq!(
                create(&client, "source", &restored, true).unwrap(),
                "target"
            );
            let requests = worker.join().unwrap();
            let forks: Vec<_> = requests
                .iter()
                .filter(|(path, _)| path.contains("/fork "))
                .collect();
            assert_eq!(forks.len(), 2);
            assert_eq!(forks[0], forks[1]);
            let inputs: Vec<_> = requests
                .iter()
                .filter(|(path, _)| path.contains("/inputs "))
                .collect();
            assert_eq!(
                inputs.last().unwrap().1,
                json!({"id":"input","text":"original prompt","mode":"queue"})
            );
            if failed_step == 1 {
                assert_eq!(inputs[0], inputs[1]);
            }
            assert!(
                requests
                    .iter()
                    .all(|(path, _)| !path.contains("/claim") && !path.contains("/source/inputs"))
            );
        }
    }

    #[gpui::test]
    fn failed_composer_keeps_immutable_payload_and_retry_identity(cx: &mut TestAppContext) {
        let (client, worker) = server(vec![200, 502, 200, 200]);
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.set_fork_client(client);
            view.prefill("source draft", cx);
            view.open_fork_composer("original prompt".into(), cx);
            view.create_composed_fork(cx);
            view.create_composed_fork(cx);
            assert!(view.has_fork_work());
            assert!(view.has_local_work(cx));
        });
        cx.run_until_parked();
        let saved = view.update(cx, |view, cx| {
            let saved = view.capture_fork_composer(cx).unwrap();
            assert!(saved.identity.is_some());
            view.editor
                .update(cx, |editor, cx| editor.set_text("unsent changed text", cx));
            let edited = view.capture_fork_composer(cx).unwrap();
            assert_eq!(edited.identity, saved.identity);
            assert_eq!(edited.prompt, saved.prompt);
            assert_eq!(edited.draft.as_deref(), Some("unsent changed text"));
            view.restore_fork_composer(saved.clone(), cx);
            assert!(!view.has_fork_work());
            assert_eq!(view.box_text(cx), "unsent changed text");
            saved
        });
        cx.run_until_parked();
        let opened = cx.new(|cx| {
            cx.subscribe(
                &view,
                |events: &mut Vec<OpenSession>, _, event: &CompanionCreated, _| {
                    assert!(event.dock);
                    events.push(event.session.clone());
                },
            )
            .detach();
            Vec::<OpenSession>::new()
        });
        view.update(cx, SessionView::create_composed_fork);
        cx.run_until_parked();
        let requests = worker.join().unwrap();
        assert_eq!(requests[1], requests[3]);
        assert_eq!(requests[0], requests[2]);
        opened.read_with(cx, |events, _| {
            assert_eq!(events[0].session, saved.identity.unwrap().0);
        });
        view.update(cx, |view, cx| {
            assert!(view.fork_composer.is_none());
            assert_eq!(view.box_text(cx), "unsent changed text");
            view.open_fork_composer("another prompt".into(), cx);
            assert!(
                view.capture_fork_composer(cx).unwrap().identity.is_none(),
                "an intentional new fork gets a new identity even at the same boundary"
            );
        });
    }

    #[gpui::test]
    fn a_later_refusal_keeps_the_uncertain_fork_identity(cx: &mut TestAppContext) {
        // a lost reply, then an authorization refusal that cannot disprove earlier acceptance.
        let (client, worker) = server(vec![502, 403]);
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.set_fork_client(client);
            view.open_fork_composer("refused prompt".into(), cx);
            view.create_composed_fork(cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert!(view.capture_fork_composer(cx).unwrap().identity.is_some());
            view.create_composed_fork(cx);
        });
        cx.run_until_parked();
        worker.join().unwrap();
        view.update(cx, |view, cx| {
            assert!(view.capture_fork_composer(cx).unwrap().identity.is_some());
            assert_eq!(view.fork_submit_label(), Some("Retry saved fork"));
            assert_eq!(view.editor.read(cx).text(), "refused prompt");
            view.cancel_fork_composer(cx);
            assert_eq!(view.fork_recoveries.len(), 1);
        });
    }

    #[gpui::test]
    fn definitive_precreation_failure_leaves_composer_editable_and_cancelable(
        cx: &mut TestAppContext,
    ) {
        let (client, worker) = server(vec![400]);
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.set_fork_client(client);
            view.open_fork_composer("editable prompt".into(), cx);
            view.create_composed_fork(cx);
        });
        cx.run_until_parked();
        worker.join().unwrap();
        view.update(cx, |view, cx| {
            assert!(view.capture_fork_composer(cx).unwrap().identity.is_none());
            assert_eq!(view.editor.read(cx).text(), "editable prompt");
            view.cancel_fork_composer(cx);
            assert!(view.fork_composer.is_none());
        });
    }

    #[gpui::test]
    fn send_opens_fork_draft_before_creating_the_edited_fork(cx: &mut TestAppContext) {
        let (client, worker) = server(vec![200, 200]);
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.set_fork_client(client);
            view.set_box("/fork explain this", cx);
            view.send(false, false, cx);
            let draft = view.fork_composer.as_ref().expect("first Send opens draft");
            assert!(draft.saved.identity.is_none());
            assert!(!draft.pending);
            assert_eq!(view.box_text(cx), "explain this");
            view.set_box("/goal literal edited prompt", cx);
            view.send(false, false, cx);
        });
        cx.run_until_parked();
        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].0.contains("/fork "));
        assert_eq!(requests[1].1["text"], "/goal literal edited prompt");
    }

    struct FooterPreview(Entity<SessionView>);

    impl gpui::Render for FooterPreview {
        fn render(
            &mut self,
            window: &mut gpui::Window,
            cx: &mut Context<Self>,
        ) -> impl IntoElement {
            let composer = self
                .0
                .update(cx, |view, cx| view.composer(&self.0, window, cx));
            div()
                .size_full()
                .flex()
                .flex_col()
                .justify_end()
                .font_family(theme::SANS)
                .child(composer)
        }
    }

    #[gpui::test]
    fn typed_mode_commands_show_footer_indicators_without_activating(cx: &mut TestAppContext) {
        let view = cx.new(make_view);
        let (_, cx) = cx.add_window_view(|_, _| FooterPreview(view.clone()));
        for width in [360., 800.] {
            cx.simulate_resize(gpui::size(px(width), px(650.)));
            view.update(cx, |view, cx| view.set_box("ordinary message", cx));
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear();
            });
            let normal = cx.debug_bounds("composer-text").unwrap();
            for (text, mode) in [
                ("/fork", "Fork"),
                ("/fork explain this", "Fork"),
                ("/plan", "Plan"),
                ("/plan on", "Plan"),
                ("/plan invalid", "Plan"),
                ("/goal", "Goal"),
                ("/goal finish this", "Goal"),
            ] {
                view.update(cx, |view, cx| view.set_box(text, cx));
                cx.run_until_parked();
                cx.update(|window, cx| {
                    window.refresh();
                    window.draw(cx).clear();
                });
                let indicator_selector = match mode {
                    "Fork" => "composer-mode-indicator-Fork",
                    "Plan" => "composer-mode-indicator-Plan",
                    "Goal" => "composer-mode-indicator-Goal",
                    _ => unreachable!(),
                };
                let shell = cx.debug_bounds("composer-field").unwrap();
                let footer = cx.debug_bounds("composer-footer").unwrap();
                let indicator = cx.debug_bounds(indicator_selector).unwrap();
                let text_bounds = cx.debug_bounds("composer-text").unwrap();
                assert_eq!(text_bounds.left(), normal.left());
                assert_eq!(text_bounds.size.width, normal.size.width);
                let send = cx.debug_bounds("composer-send-button").unwrap();
                assert!(send.left() >= footer.left() && send.right() <= footer.right());
                assert!(send.top() >= shell.bottom() && send.bottom() <= footer.bottom());
                assert!(indicator.top() >= shell.bottom());
                assert!(indicator.bottom() <= footer.bottom());
                assert!(indicator.left() >= footer.left() && indicator.right() <= footer.right());
                assert!(cx.debug_bounds("composer-mode-icon").is_none());
                assert!(cx.debug_bounds("fork-destination").is_none());
                assert!(cx.debug_bounds("composer-picker-Model").is_some());
                assert!(cx.debug_bounds("composer-picker-Effort").is_some());
                view.read_with(cx, |view, cx| {
                    assert!(view.fork_composer.is_none());
                    assert_eq!(view.editor.read(cx).text(), text);
                });
            }
            view.update(cx, |view, cx| view.set_box("ordinary message", cx));
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear();
            });
            view.read_with(cx, |view, cx| {
                assert_eq!(
                    crate::composer::Mode::of(view.editor.read(cx).text(), false, false),
                    crate::composer::Mode::Compose
                );
            });
            for indicator in [
                "composer-mode-indicator-Fork",
                "composer-mode-indicator-Plan",
                "composer-mode-indicator-Goal",
            ] {
                assert!(cx.debug_bounds(indicator).is_none());
            }
        }
    }

    #[gpui::test]
    fn fork_mode_stays_in_footer_without_narrowing_the_editor(cx: &mut TestAppContext) {
        let view = cx.new(make_view);
        let (_, cx) = cx.add_window_view(|_, _| FooterPreview(view.clone()));
        for width in [360., 800.] {
            cx.simulate_resize(gpui::size(px(width), px(650.)));
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear();
            });
            let normal = cx.debug_bounds("composer-text").unwrap();
            view.update(cx, |view, cx| {
                assert!(view.open_fork_composer("/plan keep this draft literal".into(), cx));
            });
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear();
            });
            let field = cx.debug_bounds("composer-field").unwrap();
            let text = cx.debug_bounds("composer-text").unwrap();
            let footer = cx.debug_bounds("composer-footer").unwrap();
            let mode = cx.debug_bounds("fork-destination").unwrap();
            let send = cx.debug_bounds("composer-send-button").unwrap();
            assert!(
                mode.top() >= field.bottom() && mode.bottom() <= footer.bottom(),
                "fork mode belongs in the footer at {width}: {mode:?}, {field:?}, {footer:?}"
            );
            assert_eq!(text.left(), normal.left(), "no chip column at {width}");
            assert_eq!(
                text.size.width, normal.size.width,
                "full-width draft at {width}"
            );
            assert!(cx.debug_bounds("composer-mode-icon").is_none());
            for bounds in [mode, send] {
                assert!(bounds.left() >= footer.left() && bounds.right() <= footer.right());
                assert!(bounds.top() >= field.bottom() && bounds.bottom() <= footer.bottom());
            }
            cx.simulate_click(mode.center(), gpui::Modifiers::default());
            view.read_with(cx, |view, cx| {
                assert!(view.fork_composer.is_none());
                assert_eq!(view.editor.read(cx).text(), "/plan keep this draft literal");
            });
            view.update(cx, |view, cx| view.set_box("", cx));
        }
    }

    #[gpui::test]
    fn one_editor_routes_literal_commands_and_retry_once_per_key_release(cx: &mut TestAppContext) {
        let (client, worker) = server(vec![200, 502, 200, 502]);
        let (view, cx) = cx.add_window_view(|_, cx| make_view(cx));
        cx.update(|_, cx| crate::shortcuts::init(cx));
        cx.simulate_resize(gpui::size(px(800.), px(650.)));
        view.update(cx, |view, cx| {
            view.set_fork_client(client);
            view.open_fork_composer("/stop".into(), cx);
            assert!(
                view.slash.items.is_none(),
                "fork prompts are literal, never source commands"
            );
            view.create_composed_fork(cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
        assert!(cx.debug_bounds("fork-destination").is_some());
        assert!(
            cx.debug_bounds("fork-composer").is_none(),
            "there is no second editor card"
        );
        let send = cx.debug_bounds("composer-send-button").unwrap();
        let shell = cx.debug_bounds("composer-field").unwrap();
        assert!(send.top() >= shell.bottom() && send.right() <= shell.right());
        cx.update(|window, cx| {
            gpui::Focusable::focus_handle(view.read(cx).editor.read(cx), cx).focus(window);
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        worker.join().unwrap();
        let before = view.read_with(cx, |view, _| {
            view.fork_composer.as_ref().unwrap().error.clone()
        });
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        assert!(!view.read_with(cx, |view, _| view.fork_composer_pending()));
        view.read_with(cx, |view, _| {
            assert_eq!(view.fork_composer.as_ref().unwrap().error, before);
        });
    }

    #[gpui::test]
    fn recovery_links_navigate_both_directions_and_activate_on_release(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| make_view(cx));
        let opened = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|_, cx| {
            let opened = opened.clone();
            cx.subscribe(&view, move |_, _: &OpenSession, _| {
                opened.set(opened.get() + 1);
            })
            .detach();
        });
        view.update(cx, |view, cx| {
            view.open_fork_composer("active".into(), cx);
            view.fork_composer.as_mut().unwrap().saved.identity =
                Some(("active-target".into(), "active-input".into()));
            view.fork_recoveries.push(Saved {
                seq: 1,
                prompt: "recovered".into(),
                draft: None,
                attachments: Vec::new(),
                identity: Some(("saved-target".into(), "saved-input".into())),
            });
            cx.notify();
        });
        cx.simulate_resize(gpui::size(px(800.), px(650.)));
        cx.run_until_parked();
        let target_bounds = cx.debug_bounds("open-fork-target").unwrap();
        cx.simulate_click(target_bounds.center(), gpui::Modifiers::default());
        assert_eq!(opened.get(), 1);
        let target = cx.update(|window, cx| window.focused(cx).unwrap());
        cx.simulate_keystrokes("tab");
        let saved = cx.update(|window, cx| window.focused(cx).unwrap());
        assert_ne!(saved, target);
        cx.simulate_keystrokes("tab");
        assert_ne!(cx.update(|window, cx| window.focused(cx).unwrap()), saved);
        cx.simulate_keystrokes("shift-tab");
        cx.update(|window, cx| assert_eq!(window.focused(cx), Some(saved.clone())));
        cx.simulate_keystrokes("shift-tab");
        cx.update(|window, cx| assert_eq!(window.focused(cx), Some(target)));
        cx.simulate_keystrokes("enter");
        assert_eq!(opened.get(), 1);
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        assert_eq!(opened.get(), 2);
        cx.simulate_keystrokes("tab");
        cx.simulate_keystrokes("enter");
        view.read_with(cx, |view, cx| assert_eq!(view.box_text(cx), "active"));
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        view.read_with(cx, |view, cx| assert_eq!(view.box_text(cx), "recovered"));
    }

    #[gpui::test]
    fn removing_destination_keeps_text_and_uncertain_attempt(cx: &mut TestAppContext) {
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.open_fork_composer("fork draft".into(), cx);
            view.fork_composer.as_mut().unwrap().saved.identity =
                Some(("target".into(), "input".into()));
            view.cancel_fork_composer(cx);
            assert!(view.fork_composer.is_none());
            assert_eq!(view.box_text(cx), "fork draft");
            assert_eq!(
                view.capture_local(cx).0.fork_recoveries[0].identity,
                Some(("target".into(), "input".into()))
            );
        });
    }

    #[gpui::test]
    fn stop_in_footer_is_independent_of_fork_submit_and_preserves_draft(cx: &mut TestAppContext) {
        let (client, worker) = server(vec![200, 200]);
        let (view, cx) = cx.add_window_view(|_, cx| make_view(cx));
        cx.update(|_, cx| crate::shortcuts::init(cx));
        cx.simulate_resize(gpui::size(px(700.), px(650.)));
        view.update(cx, |view, cx| {
            view.set_fork_client(client);
            view.transcript.state.turn = Some("live-turn".into());
            view.steering.controller = "another-client".into();
            view.open_fork_composer("Keep this fork draft".into(), cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
        let stop = cx.debug_bounds("composer-stop-button").unwrap();
        let send = cx.debug_bounds("composer-send-button").unwrap();
        let shell = cx.debug_bounds("composer-field").unwrap();
        let metadata = cx.debug_bounds("composer-footer").unwrap();
        assert!(stop.left() >= metadata.left() && stop.top() >= shell.bottom());
        assert!(
            send.left() >= shell.left()
                && send.right() <= shell.right()
                && send.top() >= shell.bottom()
                && send.bottom() <= metadata.bottom() + px(1.),
            "send {send:?}, stop {stop:?}, shell {shell:?}, metadata {metadata:?}"
        );
        assert!(
            send.left() >= stop.right() || send.top() >= stop.bottom(),
            "actions overlap: send {send:?}, stop {stop:?}"
        );
        assert!(metadata.top() >= shell.bottom());
        assert!(cx.debug_bounds("stop").is_none());
        cx.simulate_click(stop.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        let requests = worker.join().unwrap();
        assert!(requests[0].0.starts_with("POST /v1/sessions/source/claim "));
        assert!(
            requests[1]
                .0
                .starts_with("POST /v1/sessions/source/interrupt ")
        );
        assert_eq!(requests[1].1, json!({"turn":"live-turn"}));
        view.read_with(cx, |view, cx| {
            assert_eq!(view.box_text(cx), "Keep this fork draft");
            assert!(
                view.fork_composer
                    .as_ref()
                    .unwrap()
                    .saved
                    .identity
                    .is_none()
            );
            assert!(!view.fork_composer_pending());
        });
    }

    #[gpui::test]
    fn blank_fork_submit_is_enabled_and_source_stop_is_independent(cx: &mut TestAppContext) {
        let (client, worker) = server(vec![200]);
        let (view, cx) = cx.add_window_view(|_, cx| make_view(cx));
        view.update(cx, |view, cx| {
            view.set_fork_client(client);
            view.open_fork_composer(String::new(), cx);
        });
        cx.simulate_resize(gpui::size(px(600.), px(500.)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
        });
        let send = cx.debug_bounds("composer-send-button").unwrap();
        let footer = cx.debug_bounds("composer-footer").unwrap();
        let composer = cx.debug_bounds("session-composer").unwrap();
        assert!(
            footer.bottom() <= composer.bottom() + px(1.),
            "footer {footer:?}, composer {composer:?}"
        );
        assert!(
            send.top() >= px(0.) && send.bottom() <= px(500.),
            "send {send:?}"
        );
        cx.simulate_click(send.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(worker.join().unwrap().len(), 1);
        view.read_with(cx, |view, _| assert!(view.fork_composer.is_none()));
    }

    #[gpui::test]
    fn fork_storage_failure_keeps_identity_and_frozen_prompt(cx: &mut TestAppContext) {
        let (client, worker) = server(vec![200, 200]);
        let view = view(cx);
        let path =
            std::env::temp_dir().join(format!("ev-fork-save-error-{}", ev_client::new_input_id()));
        std::fs::write(&path, b"not a directory").unwrap();
        view.update(cx, |view, cx| {
            view.set_fork_client(client);
            view.forking.directory = Some(path.clone());
            view.open_fork_composer("frozen prompt".into(), cx);
            view.create_composed_fork(cx);
        });
        cx.run_until_parked();
        let identity = view.read_with(cx, |view, cx| {
            let saved = view.capture_fork_composer(cx).unwrap();
            assert!(
                saved.identity.is_some(),
                "any persistence error may follow a rename; keep its identity"
            );
            saved.identity.unwrap()
        });
        std::fs::remove_file(&path).unwrap();
        view.update(cx, |view, cx| {
            view.editor
                .update(cx, |editor, cx| editor.set_text("unsent edit", cx));
            view.create_composed_fork(cx);
        });
        cx.run_until_parked();
        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].1["id"], identity.0);
        assert_eq!(requests[1].1["id"], identity.1);
        assert_eq!(requests[1].1["text"], "frozen prompt");
        view.read_with(cx, |view, cx| assert_eq!(view.box_text(cx), "unsent edit"));
        std::fs::remove_dir_all(path).unwrap();
    }

    #[gpui::test]
    fn completing_a_fork_keeps_edited_legacy_recovery_drafts(cx: &mut TestAppContext) {
        let view = view(cx);
        view.update(cx, |view, _| {
            let target = ev_client::new_input_id();
            view.fork_recoveries.push(Saved {
                seq: 7,
                prompt: "sent".into(),
                attachments: Vec::new(),
                identity: Some((target.clone(), ev_client::new_input_id())),
                draft: Some("unsent variant".into()),
            });
            view.forget_fork_identity(&target);
            assert_eq!(
                view.fork_recoveries.len(),
                1,
                "settling a retry must not discard unsent edits"
            );
            assert_eq!(
                view.fork_recoveries[0].draft.as_deref(),
                Some("unsent variant")
            );
            assert!(view.fork_recoveries[0].identity.is_none());
        });
    }

    #[gpui::test]
    fn legacy_prompt_retry_survives_autosave_and_restart(cx: &mut TestAppContext) {
        let target = ev_client::new_input_id();
        let input = ev_client::new_input_id();
        let original = view(cx);
        let local = original.update(cx, |view, cx| {
            let legacy = super::super::local::LocalState {
                fork_composer: Some(Saved {
                    seq: 7,
                    prompt: "frozen prompt".into(),
                    attachments: Vec::new(),
                    identity: Some((target.clone(), input.clone())),
                    draft: Some("unsent edit".into()),
                }),
                ..Default::default()
            };
            view.restore_local(legacy, "unsent edit", cx);
            view.capture_local(cx).0
        });
        let (client, worker) = server(vec![200, 200]);
        let restored = view(cx);
        restored.update(cx, |view, cx| {
            view.set_fork_client(client);
            view.restore_local(local, "unsent edit", cx);
            view.create_composed_fork(cx);
        });
        cx.run_until_parked();
        restored.read_with(cx, |view, cx| {
            assert!(
                view.fork_composer.is_none(),
                "{:?}",
                view.capture_fork_composer(cx)
            );
            assert_eq!(view.box_text(cx), "unsent edit");
        });
        let requests = worker.join().unwrap();
        assert_eq!(requests[0].1["id"], target);
        assert_eq!(requests[1].1["id"], input);
        assert_eq!(requests[1].1["text"], "frozen prompt");
    }

    #[gpui::test]
    fn first_closed_response_keeps_the_durable_fork_identity(cx: &mut TestAppContext) {
        let (client, worker) = server(vec![410, 200, 200]);
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.set_fork_client(client);
            view.open_fork_composer("frozen prompt".into(), cx);
            view.create_composed_fork(cx);
        });
        cx.run_until_parked();
        let (identity, directory) = view.read_with(cx, |view, cx| {
            let saved = view.capture_fork_composer(cx).unwrap();
            assert!(
                saved.identity.is_some(),
                "closed must not leave a durable request with no in-memory identity"
            );
            (
                saved.identity.unwrap(),
                view.forking.directory.clone().unwrap(),
            )
        });
        view.update(cx, |view, cx| {
            view.editor
                .update(cx, |editor, cx| editor.set_text("unsent edit", cx));
            view.create_composed_fork(cx);
        });
        cx.run_until_parked();
        let requests = worker.join().unwrap();
        assert_eq!(requests[0], requests[1]);
        assert_eq!(requests[1].1["id"], identity.0);
        assert_eq!(requests[2].1["id"], identity.1);
        assert_eq!(requests[2].1["text"], "frozen prompt");
        assert_eq!(
            crate::fork_intents::discover(&directory).unwrap().0,
            [] as [crate::fork_intents::Intent; 0]
        );
        view.read_with(cx, |view, cx| assert_eq!(view.box_text(cx), "unsent edit"));
    }

    impl SessionView {
        fn fork_from_for_test_advance(&mut self) {
            let ev_protocol::Entry::Turn(turn) = self.transcript.entries.last_mut().unwrap() else {
                panic!("turn")
            };
            turn.items.push(ev_protocol::Item::Assistant {
                seq: 100,
                text: "later".into(),
                time: "2026-10-23T12:00:00Z".parse().unwrap(),
                interrupted: false,
                marks: Vec::new(),
            });
        }
    }
}
