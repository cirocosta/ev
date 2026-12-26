//! immutable chat scrollback for an open assistant. the folder and its indexes
//! always describe just the journal that owns the active controls.
use super::{Publisher, SessionKey, SessionSnap, Status, inline};
use crate::row::{BlockKind, LinkTarget, NoteKind, NoteRow, Role, Row, RowBody, TurnState};
use crate::tree::{Change, Tree};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct History {
    epoch: u64,
    started: bool,
    empty: u8,
    oldest: Option<Arc<ev_protocol::Assistant>>,
    pub(super) waiting: Option<SessionKey>,
    view: Tree<Row>,
    prefix: usize,
    changes: Vec<Change>,
}

impl History {
    pub(super) fn ready(&self, snap: &SessionSnap) -> bool {
        // the old shared follow can still be catching up with the close.
        snap.closed
            || matches!(snap.status, Status::Missing | Status::MissingReason(_))
            || (snap.status == Status::Live && !self.matches(snap))
    }

    fn matches(&self, source: &SessionSnap) -> bool {
        let Some(before) = source.facts.assistant.as_ref() else {
            return false;
        };
        let Some(after) = self.oldest.as_ref() else {
            return false;
        };
        after.previous.as_deref() == Some(&source.id)
            && before.owner == after.owner
            && before.chapter > 0
            && before.chapter.checked_add(1) == Some(after.chapter)
    }
}

impl Publisher {
    pub(super) fn request_earlier(&mut self) {
        let Some(previous) = self
            .history
            .oldest
            .as_ref()
            .and_then(|a| a.previous.as_ref())
        else {
            return;
        };
        if self.history.waiting.is_some() || self.folder.closed || previous == &*self.folder.id {
            return;
        }
        let key = SessionKey::new(&self.folder.machine, previous);
        self.follow_child(key.clone());
        self.history.waiting = Some(key);
        // a shared follow may already hold the final snapshot.
        self.folder.pending.news = true;
    }

    pub(super) fn project_history(&mut self, snap: &mut SessionSnap) {
        if self.history.epoch != snap.rows_epoch || snap.closed {
            if let Some(key) = self.history.waiting.take() {
                self.release_child(&key);
            }
            snap.full |= self.history.prefix != 0;
            self.history = History {
                epoch: snap.rows_epoch,
                ..History::default()
            };
        }
        if snap.closed || snap.facts.assistant.is_none() {
            return;
        }
        // never follow a predecessor while replay might still deliver a close.
        if !self.history.started && snap.status == Status::Live {
            self.history.started = true;
            self.history.oldest.clone_from(&snap.facts.assistant);
            self.request_earlier();
        }
        if let Some(key) = self.history.waiting.clone() {
            let source = self.links.get(&key).map(|link| link.slot.load());
            if source.as_ref().is_none_or(|s| self.history.ready(s)) {
                self.history.waiting = None;
                self.release_child(&key);
                let size = self.history.prefix;
                if !source
                    .as_ref()
                    .is_some_and(|s| self.history.prepend(&key, s))
                {
                    self.history.oldest = None;
                } else if self.history.prefix == size && self.history.empty < 8 {
                    self.history.empty += 1;
                    self.request_earlier();
                } else {
                    self.history.empty = 0;
                }
            }
        }
        snap.history_more = self.history.waiting.is_none()
            && self
                .history
                .oldest
                .as_ref()
                .and_then(|a| a.previous.as_deref())
                .is_some_and(|id| id != &*self.folder.id);
        self.history.compose(snap);
    }
}

impl History {
    fn prepend(&mut self, key: &SessionKey, source: &SessionSnap) -> bool {
        if !source.closed || source.id != key.id || !self.matches(source) {
            return false;
        }
        let salt = inline::hash_key(key);
        let rows = source
            .rows
            .range(source.history_len..source.rows.len())
            .filter_map(|row| {
                // skip nested child sessions and everything with a live action.
                if row.depth != 1 {
                    return None;
                }
                let body = match &*row.body {
                    RowBody::Text(text) if matches!(text.role, Role::User | Role::Answer) => {
                        let mut block = text.clone();
                        block.journal_seq = None;
                        block.live = false;
                        if matches!(block.kind, BlockKind::Image { .. }) {
                            block.kind = BlockKind::Paragraph;
                            if block.text.is_empty() {
                                block.text = "Image".into();
                            }
                        }
                        let shell = |span: &crate::row::model::Span| {
                            matches!(span.target.as_deref(), Some(LinkTarget::Shell { .. }))
                        };
                        if block.spans.iter().any(shell) {
                            for span in Arc::make_mut(&mut block.spans) {
                                if shell(span) {
                                    span.link = None;
                                    span.target = None;
                                }
                            }
                        }
                        RowBody::Text(block)
                    }
                    RowBody::TurnEnd(end)
                        if matches!(end.state, TurnState::Failed | TurnState::Interrupted) =>
                    {
                        let message = end.error.as_deref().filter(|error| {
                            !error.contains("the session log reached its size limit")
                        });
                        RowBody::Note(NoteRow {
                            kind: NoteKind::Mode,
                            text: message.unwrap_or("Work was interrupted").into(),
                            detail: "".into(),
                            lines: (0, 0),
                        })
                    }
                    RowBody::Attachments(images) if images.source.is_none() => {
                        RowBody::Attachments(crate::row::AttachmentsRow {
                            opens: false,
                            journal_seq: None,
                            items: Arc::clone(&images.items),
                            source: Some(key.clone()),
                        })
                    }
                    _ => return None,
                };
                Some(Row {
                    id: inline::remap(salt, row.id),
                    depth: 0,
                    body: Arc::new(body),
                    ..*row
                })
            });
        let old = self.view.len();
        self.view.splice(0..0, rows);
        self.prefix += self.view.len() - old;
        self.oldest.clone_from(&source.facts.assistant);
        true
    }

    fn compose(&mut self, snap: &mut SessionSnap) {
        if self.prefix == 0 {
            return;
        }
        let offset = self.prefix;
        // splice in reverse so all old indices remain valid. a first publish
        // with history needs the entire live suffix, including earlier turns.
        if snap.full || self.view.len() == offset {
            self.view
                .splice(offset..self.view.len(), snap.rows.iter().cloned());
        } else {
            for change in snap.changes.iter().rev() {
                self.view.splice(
                    offset + change.old.start..offset + change.old.end,
                    snap.rows.range(change.new.clone()).cloned(),
                );
            }
        }
        snap.full = !self.view.take_changes(&mut self.changes);
        snap.changes = Arc::from(self.changes.as_slice());
        snap.history_len = offset;
        snap.rows = self.view.clone();
    }
}
