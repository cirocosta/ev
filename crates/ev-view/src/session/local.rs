//! Safe local editing state. Nothing here can resume or submit a turn.
use super::SessionView;
use gpui::{Context, ListOffset, px};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct LocalState {
    pub fork_attempts: Vec<(u64, String)>,
    #[serde(default)]
    pub fork_composer: Option<super::fork_composer::Saved>,
    #[serde(default)]
    pub fork_recoveries: Vec<super::fork_composer::Saved>,
    pub aside_attempts: Vec<super::aside::Attempt>,
    pub aside_attempt: Option<super::aside::Attempt>,
    pub row: usize,
    pub offset: f32,
    pub tail: bool,
    pub folds: super::rows::Folds,
    pub attachments: Vec<ev_protocol::Attachment>,
    pub interrupted_uploads: Vec<String>,
}

impl SessionView {
    pub(crate) fn merge_recovered_local(
        &mut self,
        local: &LocalState,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        for saved in &local.fork_recoveries {
            if !self.fork_recoveries.contains(saved) {
                self.fork_recoveries.push(saved.clone());
            }
        }
        if let Some(saved) = &local.fork_composer
            && self
                .capture_fork_composer(cx)
                .is_some_and(|current| current != *saved)
            && !self.fork_recoveries.contains(saved)
        {
            self.fork_recoveries.push(saved.clone());
        }
        self.attaching.restore(&local.attachments);
        self.attaching
            .restore_interrupted(&local.interrupted_uploads);
        self.forking.restore_attempts(&local.fork_attempts);
        for attempt in &local.aside_attempts {
            if !self.aside_attempts.contains(attempt) {
                self.aside_attempts.push(attempt.clone());
            }
        }
        if self.fork_composer.is_none()
            && let Some(saved) = local.fork_composer.clone()
        {
            self.restore_fork_composer(saved, cx);
        }
        if self.aside.is_some()
            && let Some(attempt) = &local.aside_attempt
            && !self.aside_attempts.contains(attempt)
        {
            self.aside_attempts.push(attempt.clone());
        }
        if self.aside.is_none()
            && let Some(attempt) = local.aside_attempt.clone()
        {
            self.restore_aside_attempt(attempt);
        }
        self.recover_text(text, cx);
    }

    pub(crate) fn recover_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let current = self.editor.read(cx).text().to_string();
        let text = if current.is_empty() {
            text.to_owned()
        } else {
            format!("{current}\n{text}")
        };
        self.editor
            .update(cx, |editor, cx| editor.set_text(&text, cx));
        cx.notify();
    }

    pub(crate) fn capture_local(&self, cx: &gpui::App) -> (LocalState, String) {
        let top = self.list.logical_scroll_top();
        let (attachments, interrupted_uploads) = self.attaching.capture();
        let mut local = self.restore_anchor.clone().unwrap_or_else(|| LocalState {
            row: top.item_ix,
            offset: f32::from(top.offset_in_item),
            tail: self.at_tail.get(),
            folds: self.folds.clone(),
            ..LocalState::default()
        });
        if let Some(search) = &self.feed_search {
            local.row = search.original.top.item_ix;
            local.offset = f32::from(search.original.top.offset_in_item);
            local.tail = search.original.tail;
            local.folds = search.original.folds.clone();
        }
        local.fork_attempts = self.forking.attempts();
        local.fork_composer = self.capture_fork_composer(cx);
        local.fork_recoveries.clone_from(&self.fork_recoveries);
        local.aside_attempts.clone_from(&self.aside_attempts);
        local.aside_attempt = self.aside.as_ref().map(|aside| aside.attempt.clone());
        local.attachments = attachments;
        local.interrupted_uploads = interrupted_uploads;
        (local, self.editor.read(cx).text().to_string())
    }

    pub(crate) fn restore_local(&mut self, local: LocalState, text: &str, cx: &mut Context<Self>) {
        // restore runs only when the entity is first constructed, never over an edit.
        self.editor
            .update(cx, |editor, cx| editor.set_text(text, cx));
        self.attaching.restore(&local.attachments);
        self.attaching
            .restore_interrupted(&local.interrupted_uploads);
        self.forking.restore_attempts(&local.fork_attempts);
        self.fork_recoveries.clone_from(&local.fork_recoveries);
        if let Some(saved) = local.fork_composer.clone() {
            self.restore_fork_composer(saved, cx);
        }
        self.aside_attempts.clone_from(&local.aside_attempts);
        if let Some(attempt) = local.aside_attempt.clone() {
            self.restore_aside_attempt(attempt);
        }
        if !local.interrupted_uploads.is_empty() {
            self.notice = Some(format!(
                "Uploads interrupted: {}. Select these files again to attach them.",
                local.interrupted_uploads.join(", ")
            ));
        }
        self.opening = super::listing::Opening::Applied;
        self.restore_anchor = Some(local);
        self.apply_restored_anchor(cx);
        cx.notify();
    }

    pub(super) fn apply_restored_anchor(&mut self, cx: &mut Context<Self>) {
        if !self.replayed {
            return;
        }
        let Some(local) = self.restore_anchor.take() else {
            return;
        };
        self.folds = local.folds;
        self.sync_children(cx);
        self.relayout(false);
        self.at_tail.set(local.tail);
        if local.tail {
            self.keep_tail();
        } else {
            self.list.scroll_to(ListOffset {
                item_ix: local.row.min(self.list.item_count().saturating_sub(1)),
                offset_in_item: px(if local.offset.is_finite() {
                    local.offset.max(0.)
                } else {
                    0.
                }),
            });
        }
    }
}

#[cfg(test)]
impl SessionView {
    pub(crate) fn transcript_render_count(&self, cx: &gpui::App) -> usize {
        self.panes.transcript_renders(cx)
    }

    pub(crate) fn apply_workbench_event(
        &mut self,
        event: ev_protocol::Event,
        cx: &mut Context<Self>,
    ) {
        self.apply(
            vec![crate::feed::Followed::Signal(ev_client::Signal::Event(
                Box::new(event),
            ))],
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext as _, TestAppContext};
    #[test]
    fn legacy_aside_records_round_trip_without_conversion_or_submission() {
        let attempt = |name: &str| super::super::aside::Attempt {
            target: name.into(),
            input: format!("input-{name}"),
            seq: 3,
            question: format!("question-{name}"),
        };
        for (singular, plural) in [
            (Some(attempt("single")), Vec::new()),
            (None, vec![attempt("plural")]),
            (Some(attempt("single")), vec![attempt("different")]),
        ] {
            let mut cx = TestAppContext::single();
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
            let local = LocalState {
                aside_attempt: singular.clone(),
                aside_attempts: plural.clone(),
                ..Default::default()
            };
            let mut encoded = serde_json::to_value(&local).unwrap();
            encoded.as_object_mut().unwrap().remove("fork_composer");
            let decoded: LocalState = serde_json::from_value(encoded).unwrap();
            view.update(&mut cx, |view, cx| {
                view.restore_local(decoded, "legacy draft", cx);
                let captured = view.capture_local(cx).0;
                assert_eq!(captured.aside_attempt, singular);
                assert_eq!(captured.aside_attempts, plural);
                assert!(captured.fork_composer.is_none());
                assert!(view.has_local_work(cx));
                assert!(!view.has_fork_work());
                assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
            });
            cx.run_until_parked();
            view.update(&mut cx, |view, cx| {
                let recovered = LocalState {
                    aside_attempt: Some(attempt("recovered-single")),
                    aside_attempts: vec![attempt("recovered-plural")],
                    ..Default::default()
                };
                view.merge_recovered_local(&recovered, "recovered text", cx);
                let captured = view.capture_local(cx).0;
                assert!(
                    captured
                        .aside_attempts
                        .contains(&attempt("recovered-plural"))
                );
                let all: Vec<_> = captured
                    .aside_attempt
                    .iter()
                    .chain(captured.aside_attempts.iter())
                    .collect();
                assert!(all.contains(&&attempt("recovered-single")));
                if let Some(original) = &singular {
                    assert!(all.contains(&original));
                }
                for original in &plural {
                    assert!(all.contains(&original));
                }
                assert_eq!(view.sending, [] as [ev_protocol::Input; 0]);
            });
        }
    }

    #[test]
    fn restoration_preserves_text_refs_and_interrupted_uploads_without_sending() {
        let mut cx = TestAppContext::single();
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
        let local = LocalState {
            attachments: vec![ev_protocol::Attachment {
                reference: "saved-ref".into(),
                name: "diagram.png".into(),
                ..ev_protocol::Attachment::default()
            }],
            interrupted_uploads: vec!["incomplete.png".into()],
            tail: false,
            row: 42,
            offset: 14.,
            ..LocalState::default()
        };
        let text = "unsent\nmultiline draft";
        view.update(&mut cx, |view, cx| {
            view.restore_local(local.clone(), text, cx);
            let (captured, draft) = view.capture_local(cx);
            assert_eq!(draft, text);
            assert_eq!(captured.row, 42);
            assert!((captured.offset - 14.).abs() < f32::EPSILON);
            assert_eq!(captured.attachments, local.attachments);
            assert_eq!(captured.interrupted_uploads, local.interrupted_uploads);
            assert_eq!(view.sending.len(), 0);
            assert!(view.restore_anchor.is_some());
            let key = view.attaching.pending[1].key;
            view.retry_attachment(key, cx);
            assert!(matches!(
                view.attaching.pending[1].state,
                super::super::attaching::Upload::Failed(_)
            ));
            view.remove_attachment(key, cx);
            assert_eq!(view.capture_local(cx).0.interrupted_uploads.len(), 0);
        });
        cx.run_until_parked();
        view.read_with(&cx, |view, _| assert_eq!(view.sending.len(), 0));
    }
}
