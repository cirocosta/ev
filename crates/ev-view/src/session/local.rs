//! Safe local editing state. Nothing here can resume or submit a turn.
use super::SessionView;
use ev_gui::{Context, ListOffset, px};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct LocalState {
    pub fork_attempts: Vec<(u64, String)>,
    /// new snapshots refer to independent intents; old ones import on explicit retry.
    #[serde(default)]
    pub fork_intent_version: u32,
    #[serde(default)]
    pub fork_legacy_targets: Vec<String>,
    #[serde(default)]
    pub fork_composer: Option<super::fork_composer::Saved>,
    #[serde(default)]
    pub fork_recoveries: Vec<super::fork_composer::Saved>,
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
        self.mark_restored_fork_intents(local);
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
        if self.fork_composer.is_none()
            && let Some(saved) = local.fork_composer.clone()
        {
            self.restore_fork_composer(saved, cx);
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

    pub(crate) fn capture_local(&self, cx: &ev_gui::App) -> (LocalState, String) {
        let top = self.list.logical_scroll_top();
        let (attachments, interrupted_uploads) = self.attaching.capture();
        let mut local = self
            .restore_anchor
            .as_ref()
            .filter(|(_, generation)| *generation == self.scroll_intent_generation.get())
            .map_or_else(
                || LocalState {
                    row: top.item_ix,
                    offset: f32::from(top.offset_in_item),
                    tail: self.at_tail.get(),
                    folds: self.folds.clone(),
                    ..LocalState::default()
                },
                |(local, _)| local.clone(),
            );
        if let Some(search) = &self.feed_search {
            local.row = search.original.top.item_ix;
            local.offset = f32::from(search.original.top.offset_in_item);
            local.tail = search.original.tail
                && search.original.intent_generation == self.scroll_intent_generation.get();
            local.folds = search.original.folds.clone();
        }
        local.fork_intent_version = 1;
        local.fork_legacy_targets = self.forking.legacy.iter().cloned().collect();
        local.fork_legacy_targets.sort();
        local.fork_attempts = self.forking.attempts();
        local.fork_composer = self.capture_fork_composer(cx);
        local.fork_recoveries.clone_from(&self.fork_recoveries);
        local.attachments = attachments;
        local.interrupted_uploads = interrupted_uploads;
        (local, self.editor.read(cx).text().to_string())
    }

    pub(crate) fn restore_local(&mut self, local: LocalState, text: &str, cx: &mut Context<Self>) {
        // restore runs only when the entity is first constructed, never over an edit.
        self.mark_restored_fork_intents(&local);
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
        if !local.interrupted_uploads.is_empty() {
            self.notice = Some(format!(
                "Uploads interrupted: {}. Select these files again to attach them.",
                local.interrupted_uploads.join(", ")
            ));
        }
        self.opening = super::listing::Opening::Applied;
        self.restore_anchor = Some((local, self.scroll_intent_generation.get()));
        self.apply_restored_anchor(cx);
        cx.notify();
    }

    pub(super) fn apply_restored_anchor(&mut self, cx: &mut Context<Self>) {
        if !self.replayed {
            return;
        }
        let Some((local, generation)) = self.restore_anchor.take() else {
            return;
        };
        if self.scroll_intent_generation.get() != generation {
            return;
        }
        let automatic = std::mem::take(&mut self.folds.auto_full);
        self.folds = local.folds;
        self.folds.auto_full.extend(automatic);
        self.auto_expand_latest_answer();
        self.sync_children(cx);
        self.relayout(false);
        // legacy tail flags never override the actual saved reader position.
        self.at_tail.set(false);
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

#[cfg(test)]
impl SessionView {
    pub(crate) fn transcript_render_count(&self, cx: &ev_gui::App) -> usize {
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
    use ev_gui::{AppContext as _, TestAppContext};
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
            attachments: vec![
                ev_protocol::Attachment {
                    reference: "saved-ref".into(),
                    name: "diagram.png".into(),
                    size: 20_709,
                    ..ev_protocol::Attachment::default()
                },
                ev_protocol::Attachment {
                    reference: "legacy-ref".into(),
                    name: "unknown-size.png".into(),
                    ..ev_protocol::Attachment::default()
                },
            ],
            interrupted_uploads: vec!["incomplete.png".into()],
            tail: false,
            row: 42,
            offset: 14.,
            ..LocalState::default()
        };
        let text = "unsent\nmultiline draft";
        view.update(&mut cx, |view, cx| {
            view.restore_local(local.clone(), text, cx);
            assert_eq!(view.attaching.pending[0].size, 20_709);
            assert_eq!(view.attaching.pending[1].size, 0);
            assert_eq!(view.attaching.pending[2].size, 0);
            let (captured, draft) = view.capture_local(cx);
            assert_eq!(draft, text);
            assert_eq!(captured.row, 42);
            assert!((captured.offset - 14.).abs() < f32::EPSILON);
            assert_eq!(captured.attachments, local.attachments);
            assert_eq!(captured.interrupted_uploads, local.interrupted_uploads);
            assert_eq!(view.sending.len(), 0);
            assert!(view.restore_anchor.is_some());
            let key = view.attaching.pending[2].key;
            view.retry_attachment(key, cx);
            assert!(matches!(
                view.attaching.pending[2].state,
                super::super::attaching::Upload::Failed(_)
            ));
            view.remove_attachment(key, cx);
            assert_eq!(view.capture_local(cx).0.interrupted_uploads.len(), 0);
        });
        cx.run_until_parked();
        view.read_with(&cx, |view, _| assert_eq!(view.sending.len(), 0));
    }
}
