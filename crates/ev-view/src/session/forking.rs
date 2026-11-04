//! Independent continuations at persisted message boundaries.

use super::{CompanionCreated, Key, OpenSession, SessionView};
use crate::{
    cards,
    icons::{self, Icon},
    theme,
};
use ev_gui::{AnyElement, Context, Entity, IntoElement, ParentElement, Styled, div, prelude::*};
use ev_protocol::{Entry, Item};

/// Fork attempts: the retry identity of each boundary tried, and the one
/// in flight.
pub(super) struct Forking {
    pub(super) directory: Option<std::path::PathBuf>,
    pub(super) recovering: std::collections::HashSet<String>,
    pub(super) legacy: std::collections::HashSet<String>,
    targets: std::collections::HashMap<u64, String>,
    pending: Option<u64>,
    pub(super) reveal: Option<u64>,
    /// The transcript row under the pointer: only its message builds a
    /// fork control, so other rows pay nothing for it.
    row: Option<usize>,
}

impl Default for Forking {
    fn default() -> Self {
        Self {
            recovering: std::collections::HashSet::default(),
            legacy: std::collections::HashSet::default(),
            targets: std::collections::HashMap::default(),
            pending: None,
            reveal: None,
            row: None,
            #[cfg(not(test))]
            directory: crate::record::path("view-fork-intents"),
            #[cfg(test)]
            directory: Some(
                std::env::temp_dir().join(format!("ev-fork-view-{}", ev_client::new_input_id())),
            ),
        }
    }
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
    pub(crate) fn reveal_message(&mut self, seq: u64, cx: &mut Context<Self>) {
        self.forking.reveal = Some(seq);
        self.restore_anchor = None;
        self.opening = super::listing::Opening::Applied;
        self.scroll_intent_generation
            .set(self.scroll_intent_generation.get().wrapping_add(1));
        self.apply_message_reveal(cx);
    }

    pub(super) fn apply_message_reveal(&mut self, cx: &mut Context<Self>) {
        if !self.replayed {
            return;
        }
        let Some(seq) = self.forking.reveal.take() else {
            return;
        };
        if let Some(source) = self.transcript.source(seq) {
            self.reveal(source, cx);
        } else {
            self.notice = Some("The linked message is no longer available in this session.".into());
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(crate) fn set_fork_client(&mut self, client: ev_client::Client) {
        self.client = client;
    }

    /// Keeps the view, hidden or not, until its fork settles.
    pub(crate) fn has_fork_work(&self) -> bool {
        self.forking.pending.is_some() || self.fork_composer_pending()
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
                .on_mouse_down(ev_gui::MouseButton::Left, |_, window, cx| {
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
    pub(super) fn point_fork(&mut self, y: Option<ev_gui::Pixels>, cx: &mut Context<Self>) {
        let row = y.and_then(|y| self.fork_row_at(y));
        if row != self.forking.row {
            self.forking.row = row;
            self.panes.redraw_transcript(cx);
        }
    }

    fn fork_row_at(&self, y: ev_gui::Pixels) -> Option<usize> {
        let reach = ev_gui::px(CONTROLS);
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

    pub(crate) fn recover_fork_intent(
        &mut self,
        intent: &crate::fork_intents::Intent,
        cx: &mut Context<Self>,
    ) {
        if self.has_fork_work() {
            return;
        }
        if intent.source != self.id || intent.machine != self.machine {
            self.notice = Some(
                "The saved fork belongs to a different conversation. Reopen Recovery Drafts."
                    .into(),
            );
            cx.notify();
            return;
        }
        let matches = |saved: &super::fork_composer::Saved| {
            saved
                .identity
                .as_ref()
                .is_some_and(|ids| ids.0 == intent.target)
        };
        let equivalent = |saved: &super::fork_composer::Saved| {
            saved.seq == intent.seq
                && saved.prompt == intent.prompt
                && saved.attachments == intent.attachments
                && saved
                    .identity
                    .as_ref()
                    .is_some_and(|ids| Some(&ids.1) == intent.input.as_ref())
        };
        if self
            .capture_fork_composer(cx)
            .iter()
            .chain(self.fork_recoveries.iter())
            .any(|saved| matches(saved) && !equivalent(saved))
        {
            self.notice = Some("Conflicting saved requests use this fork identity. Preserve both drafts; neither was sent.".into());
            cx.notify();
            return;
        }
        if intent.input.is_some()
            && self
                .forking
                .targets
                .values()
                .any(|target| target == &intent.target)
        {
            self.notice = Some("Conflicting row and prompt requests use this fork identity. Preserve the recovery records; neither was sent.".into());
            cx.notify();
            return;
        }
        if self
            .forking
            .targets
            .get(&intent.seq)
            .is_some_and(|target| target != &intent.target)
        {
            self.notice = Some("Another pending fork already uses this message. Finish that request first; both recovery records are preserved.".into());
            cx.notify();
            return;
        }
        self.forking.recovering.insert(intent.target.clone());
        if let Some(input) = &intent.input {
            if self
                .capture_fork_composer(cx)
                .is_some_and(|saved| matches(&saved))
            {
                self.refocus = super::naming::Refocus::Box;
                return;
            }
            let index = self
                .fork_recoveries
                .iter()
                .position(matches)
                .unwrap_or_else(|| {
                    self.fork_recoveries.push(super::fork_composer::Saved {
                        seq: intent.seq,
                        prompt: intent.prompt.clone(),
                        attachments: intent.attachments.clone(),
                        identity: Some((intent.target.clone(), input.clone())),
                        draft: Some(intent.prompt.clone()),
                    });
                    self.fork_recoveries.len() - 1
                });
            self.resume_fork_composer(index, cx);
        } else {
            self.forking
                .targets
                .insert(intent.seq, intent.target.clone());
            self.fork_from(intent.seq, cx);
        }
    }

    pub(super) fn mark_restored_fork_intents(&mut self, local: &super::local::LocalState) {
        let targets = local
            .fork_attempts
            .iter()
            .map(|(_, target)| target.clone())
            .chain(
                local
                    .fork_composer
                    .iter()
                    .chain(local.fork_recoveries.iter())
                    .filter_map(|saved| saved.identity.as_ref().map(|ids| ids.0.clone())),
            );
        for target in targets {
            if local.fork_intent_version == 0 || local.fork_legacy_targets.contains(&target) {
                if !self.forking.recovering.contains(&target) {
                    self.forking.legacy.insert(target);
                }
            } else {
                self.forking.legacy.remove(&target);
                self.forking.recovering.insert(target);
            }
        }
    }

    pub(super) fn fork_intent_persisted(&mut self, target: &str, cx: &mut Context<Self>) {
        self.forking.legacy.remove(target);
        self.forking.recovering.insert(target.to_string());
        cx.notify();
    }

    pub(super) fn forget_fork_identity(&mut self, target: &str) {
        self.forking.targets.retain(|_, id| id != target);
        self.forking.recovering.remove(target);
        self.forking.legacy.remove(target);
        self.fork_recoveries.retain_mut(|saved| {
            if saved.identity.as_ref().is_none_or(|ids| ids.0 != target) {
                return true;
            }
            let Some(draft) = saved.draft.as_ref().filter(|draft| *draft != &saved.prompt) else {
                return false;
            };
            saved.prompt = draft.clone();
            saved.identity = None;
            true
        });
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
        let directory = self.forking.directory.clone();
        let recovery = self.forking.recovering.contains(&target);
        let intent = crate::fork_intents::Intent::new(
            self.machine.clone(),
            self.id.clone(),
            seq,
            target.clone(),
            None,
            String::new(),
        );
        let (client, source) = (self.client.clone(), self.id.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let prepared = cx.background_executor().spawn(async move {
                let directory = directory.ok_or_else(|| ForkError::NotSaved("Local fork recovery directory is unavailable. Check EV_STATE and preserve your draft".into()))?;
                if recovery { crate::fork_intents::Attempt::resume(&directory, &intent) } else { crate::fork_intents::Attempt::begin(&directory, &intent) }
                    .map_err(|error| if recovery && error.kind() == std::io::ErrorKind::NotFound { ForkError::NoLongerPending } else { ForkError::NotSaved(format!("Could not save the fork request under {}: {error}. Check disk space and write permissions", directory.display())) })
            }).await;
            let result = match prepared {
                Ok(attempt) => {
                    if this.update(cx, |view, cx| view.fork_intent_persisted(&target, cx)).is_err() { return; }
                    cx.background_executor().spawn(async move {
                        let fork = fork(&client, &source, &target, seq)?;
                        attempt.finish().map_err(|error| ForkError::NotSaved(format!("The fork was created, but its recovery record could not be cleared: {error}. Retry to open the same fork")))?;
                        Ok(fork)
                    }).await
                }
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |view, cx| view.forked(seq, result, cx));
        })
        .detach();
    }

    fn forked(&mut self, seq: u64, result: Result<String, ForkError>, cx: &mut Context<Self>) {
        self.forking.pending = None;
        match result {
            Ok(session) => {
                if let Some(target) = self.forking.targets.get(&seq).cloned() {
                    self.forget_fork_identity(&target);
                }
                cx.emit(CompanionCreated {
                    session: OpenSession {
                        machine: self.machine.clone(),
                        session,
                    },
                    dock: false,
                });
            }
            Err(ForkError::NoLongerPending) => {
                if let Some(target) = self.forking.targets.get(&seq).cloned() {
                    self.forget_fork_identity(&target);
                }
                self.notice = Some("This fork request is no longer pending. It may have completed in another viewer. Fork again to create a new continuation.".into());
            }
            Err(ForkError::NotSaved(error)) => {
                self.notice = Some(format!(
                    "Could not finish creating the fork: {error}. Your original conversation and draft are unchanged. Retry uses the same fork request."
                ));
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
    NoLongerPending,
    NotSaved(String),
    Failed(ev_client::Error),
}

fn fork(
    client: &ev_client::Client,
    source: &str,
    target: &str,
    seq: u64,
) -> Result<String, ForkError> {
    client
        .fork(source, target, seq)
        .map(|info| info.id)
        .map_err(ForkError::Failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_client::{Client, Endpoint};
    use ev_gui::{Entity, TestAppContext};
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

    #[ev_gui::test]
    fn linked_message_waits_for_replay_and_overrides_saved_scroll(cx: &mut TestAppContext) {
        let view = view(cx, crate::bench_client());
        view.update(cx, |view, cx| {
            view.transcript =
                ev_protocol::Transcript::from_events(&super::super::fixture::diff_session(1, 1));
            let seq = view.last_fork_seq().unwrap();
            let key = view.transcript.source(seq).unwrap();
            let local = view.capture_local(cx).0;
            view.restore_anchor = Some((local, 0));
            view.reveal_message(seq, cx);
            assert_eq!(view.forking.reveal, Some(seq));
            assert!(view.restore_anchor.is_none());
            view.apply_workbench_event(
                serde_json::from_value(
                    serde_json::json!({"type":"live", "time":"2026-11-01T12:00:00Z"}),
                )
                .unwrap(),
                cx,
            );
            assert!(view.forking.reveal.is_none());
            assert!(view.folds.open.contains(&key.0));
            assert!(view.folds.full.contains(&Key::top(key.0, key.1)));
            let index = view
                .rows
                .iter()
                .position(|(row, _)| *row == super::super::rows::Row::Item(key.0, key.1))
                .unwrap();
            assert_eq!(view.list.logical_scroll_top().item_ix, index);
            view.reveal_message(u64::MAX, cx);
            assert!(
                view.notice
                    .as_ref()
                    .is_some_and(|notice| notice.contains("linked message"))
            );
        });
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
        let (client, worker) = server(vec![
            (
                502,
                r#"{"error":"connection lost","code":"network"}"#.into(),
            ),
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
        assert_eq!(requests.len(), 2);
        let body = |request: &String| -> serde_json::Value {
            serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap()
        };
        assert_eq!(
            body(&requests[0]),
            serde_json::json!({"id":target,"seq":123})
        );
        assert_eq!(body(&requests[0]), body(&requests[1]));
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
    fn legacy_row_retry_survives_autosave_and_restart() {
        let mut cx = TestAppContext::single();
        let target = ev_client::new_input_id();
        let original = view(&mut cx, crate::bench_client());
        let local = original.update(&mut cx, |view, cx| {
            let mut legacy = super::super::local::LocalState::default();
            legacy.fork_attempts.push((123, target.clone()));
            view.restore_local(legacy, "source draft", cx);
            view.capture_local(cx).0
        });
        let (client, worker) = server(vec![(
            200,
            r#"{"id":"forked","cwd":"/w","status":"idle","updated":"2026-10-18T10:00:00Z"}"#.into(),
        )]);
        let restored = view(&mut cx, client);
        restored.update(&mut cx, |view, cx| {
            view.restore_local(local, "source draft", cx);
            view.fork_from(123, cx);
        });
        cx.run_until_parked();
        restored.read_with(&cx, |view, _| {
            assert!(view.notice.is_none(), "{:?}", view.notice);
        });
        let requests = worker.join().unwrap();
        assert_eq!(requests.len(), 1);
        let body: serde_json::Value =
            serde_json::from_str(requests[0].split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(body["id"], target);
    }
    #[test]
    fn mixed_legacy_and_independent_forks_keep_per_target_provenance() {
        let mut cx = TestAppContext::single();
        let row = ev_client::new_input_id();
        let composed = ev_client::new_input_id();
        let input = ev_client::new_input_id();
        let independent = ev_client::new_input_id();
        let original = view(&mut cx, crate::bench_client());
        let (local, directory) = original.update(&mut cx, |view, cx| {
            let legacy = super::super::local::LocalState {
                fork_attempts: vec![(7, row.clone())],
                fork_composer: Some(super::super::fork_composer::Saved {
                    seq: 8,
                    prompt: "frozen".into(),
                    attachments: Vec::new(),
                    identity: Some((composed.clone(), input.clone())),
                    draft: Some("unsent variant".into()),
                }),
                ..Default::default()
            };
            view.restore_local(legacy, "unsent variant", cx);
            let directory = view.forking.directory.clone().unwrap();
            let record = crate::fork_intents::Intent::new(
                "test".into(),
                "test".into(),
                9,
                independent.clone(),
                None,
                String::new(),
            );
            drop(crate::fork_intents::Attempt::begin(&directory, &record).unwrap());
            view.forking.targets.insert(9, independent.clone());
            view.fork_intent_persisted(&independent, cx);
            (view.capture_local(cx).0, directory)
        });
        let restored = view(&mut cx, crate::bench_client());
        restored.update(&mut cx, |view, cx| {
            view.forking.directory = Some(directory.clone());
            view.restore_local(local, "unsent variant", cx);
            assert!(view.forking.legacy.contains(&row));
            assert!(view.forking.legacy.contains(&composed));
            assert!(!view.forking.legacy.contains(&independent));
            assert!(view.forking.recovering.contains(&independent));
            assert!(!view.forking.recovering.contains(&row));
            let record = crate::fork_intents::Intent::new(
                "test".into(),
                "test".into(),
                8,
                composed.clone(),
                Some(input),
                "frozen".into(),
            );
            drop(crate::fork_intents::Attempt::begin(&directory, &record).unwrap());
            view.fork_intent_persisted(&composed, cx);
            let captured = view.capture_local(cx).0;
            assert_eq!(captured.fork_legacy_targets, vec![row]);
            assert_eq!(
                captured.fork_composer.unwrap().draft.as_deref(),
                Some("unsent variant")
            );
        });
        std::fs::remove_dir_all(directory).unwrap();
    }
}
