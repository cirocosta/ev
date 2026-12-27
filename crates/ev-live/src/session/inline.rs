//! Child sessions shown inside the parent's rows.
//!
//! Contract: a subagent call has a `Child` row. A reader who opens it sees
//! the child's own rows under it, in the parent's feed. The parent's
//! follow splices them into the rows it publishes: the child's rows
//! after the `Child` row, one level deeper than it, in the child's order.
//!
//! The child's rows keep their revisions and take new ids, so two
//! sessions with equal ids, two children, or one child shown under two
//! calls never collide: an id is a mix of the child's session, the id of
//! the call's `Child` row, and the child's own id. Bodies are shared unless
//! they need a source, a remapped delegation target, or an image fallback,
//! or are the first row of an answer, whose place in the child's journal
//! must not be looked up in the parent's.
//! A link to a shell run still holds the child's own row id.
//!
//! The published tree is kept, not built again: a change to the parent's
//! rows is applied to it region by region, and a change to a child is the
//! child's published regions spliced at its place, so the cost of a child
//! event follows the size of that event, and of the parent's edit for a
//! parent event, never the size of the parent's rows. The published
//! change list is the one of the combined tree. Rebuilding the combined
//! tree whole (a reset of the parent, or more regions than a list
//! holds) costs the parent's rows and the open children's.
//!
//! The follow of a child is the hub's own follow of that session, shared
//! with a tab that has it open. A child is followed while it is open here
//! and, once closed, while it runs (a closed child that still works keeps
//! its follow until it stops). Nested children work inside a child:
//! opening the `Child` row of a child's row asks that child's follow to
//! show its own child, and what it shows arrives as part of the child's
//! rows.
//!
//! This module is the folder's side, with no clock and no task. The
//! follow task opens and closes the follows the folder asks for
//! ([`ChildAction`]) and tells the folder when a child published.

use std::sync::Arc;

use rustc_hash::FxHashMap;

use super::{Folder, SessionSnap};
use crate::directory::SessionKey;
use crate::row::model::{AttachmentsRow, BlockKind};
use crate::row::{Kind, Row, RowBody, RowId, mix};
use crate::tree::{Change, Tree};

/// What the follow task owes the folder's inlined children.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChildAction {
    /// Follow this session, through the hub, and tell the folder when it
    /// publishes.
    Follow(SessionKey),
    /// Release the follow of this session.
    Release(SessionKey),
    /// Show or hide, inside the child `session`, the child under its row
    /// `call` (the child's own id of the row).
    Forward {
        session: SessionKey,
        call: RowId,
        open: bool,
    },
}

/// The child's rows as they were last spliced.
struct Applied {
    generation: u64,
    rows: Tree<Row>,
}

/// One child shown, or still followed.
pub(super) struct Inline {
    /// The id of the `Child` row of the call.
    call: RowId,
    key: SessionKey,
    /// Where that row is in the parent's own rows, when it is there.
    anchor: Option<usize>,
    /// The depth of the child's rows: the `Child` row's plus one.
    base: u8,
    /// How many rows of the child are in the combined tree.
    len: usize,
    /// What the child's ids are mixed with.
    salt: u64,
    applied: Option<Applied>,
    /// The latest snapshot of the child.
    snap: Option<Arc<SessionSnap>>,
    /// `snap` is not spliced yet.
    dirty: bool,
    /// The rows are shown. A closed child that runs is followed only.
    open: bool,
}

/// The id a row of the child has in the combined tree.
pub(super) fn remap(salt: u64, id: RowId) -> RowId {
    RowId::of(Kind::Part, mix(salt, id.0))
}

pub(super) fn hash_key(key: &SessionKey) -> u64 {
    use std::hash::Hasher as _;
    let mut hasher = rustc_hash::FxHasher::default();
    hasher.write(key.machine.as_bytes());
    hasher.write_u8(0);
    hasher.write(key.id.as_bytes());
    hasher.finish()
}

impl Inline {
    fn rows(&self, from: &Tree<Row>, range: std::ops::Range<usize>) -> Vec<Row> {
        from.range(range)
            .map(|row| Row {
                id: remap(self.salt, row.id),
                rev: row.rev,
                depth: row.depth.saturating_add(self.base),
                fold: row.fold,
                body: match &*row.body {
                    RowBody::Text(block) if matches!(block.kind, BlockKind::Image { .. }) => {
                        // The parent feed cannot resolve a path against the
                        // child's workspace. Keep only the alt text here.
                        let mut alt = block.clone();
                        alt.kind = BlockKind::Paragraph;
                        alt.journal_seq = None;
                        if alt.text.is_empty() {
                            alt.text = Arc::from("Image");
                        }
                        Arc::new(RowBody::Text(alt))
                    }
                    RowBody::Text(block) if block.journal_seq.is_some() => {
                        Arc::new(RowBody::Text(crate::row::model::TextBlock {
                            journal_seq: None,
                            ..block.clone()
                        }))
                    }
                    RowBody::Attachments(attachments) if attachments.source.is_none() => {
                        Arc::new(RowBody::Attachments(AttachmentsRow {
                            opens: false,
                            journal_seq: None,
                            source: Some(self.key.clone()),
                            items: Arc::clone(&attachments.items),
                        }))
                    }
                    _ => Arc::clone(&row.body),
                },
            })
            .collect()
    }
}

const INDEX_MIN_SLOTS: usize = 32;
const INDEX_AFTER_SCANS: usize = 8;

/// The state of every inlined child of a folder.
#[derive(Default)]
pub(super) struct Inlines {
    list: Vec<Inline>,
    /// First slot in current anchor order, including closed running children.
    first_slots: FxHashMap<SessionKey, usize>,
    /// Comparisons since the last change of membership or order.
    scanned: usize,
    /// The combined tree, kept while a child is open.
    pub(super) view: Option<Tree<Row>>,
    /// What the follow task must do.
    actions: Vec<ChildAction>,
}

impl Inlines {
    /// Whether the combined tree is needed.
    pub(super) fn shown(&self) -> bool {
        self.list.iter().any(|inline| inline.open)
    }

    /// Where parent row `at` is in the combined tree.
    fn view_pos(&self, at: usize) -> usize {
        at + self
            .list
            .iter()
            .filter(|inline| inline.anchor.is_some_and(|anchor| anchor < at))
            .map(|inline| inline.len)
            .sum::<usize>()
    }

    fn invalidate(&mut self) {
        self.scanned = 0;
        self.first_slots.clear();
    }

    fn remove(&mut self, at: usize) -> Inline {
        self.invalidate();
        self.list.remove(at)
    }

    fn insert(&mut self, inline: Inline) {
        self.invalidate();
        self.list.push(inline);
        self.sort();
    }

    fn first_slot(&mut self, key: &SessionKey) -> Option<usize> {
        let n = self.list.len();
        if n < INDEX_MIN_SLOTS {
            return self.list.iter().position(|inline| inline.key == *key);
        }
        if self.first_slots.is_empty() {
            // a single delivery after a close/reopen must not pay for
            // indexing the whole list.
            if self.scanned < n.saturating_mul(INDEX_AFTER_SCANS) {
                let at = self.list.iter().position(|inline| inline.key == *key);
                self.scanned = self.scanned.saturating_add(at.map_or(n, |i| i + 1));
                return at;
            }
            self.first_slots.reserve(n);
            for (at, inline) in self.list.iter().enumerate() {
                self.first_slots.entry(inline.key.clone()).or_insert(at);
            }
        }
        self.first_slots.get(key).copied()
    }

    fn sort(&mut self) {
        // parent appends can move anchors without changing slot order.
        if self
            .list
            .is_sorted_by_key(|inline| inline.anchor.unwrap_or(usize::MAX))
        {
            return;
        }
        self.invalidate();
        self.list
            .sort_by_key(|inline| inline.anchor.unwrap_or(usize::MAX));
    }
}

impl Folder {
    /// Shows (`open`) or hides the child under the `Child` row `call`, or
    /// asks the child whose rows hold `call` to do it. It does nothing for
    /// a row that is not one, and while a replay after a reset has not
    /// shown rows yet. The follow of the child starts and stops through
    /// [`Folder::take_actions`].
    pub fn inline_child(&mut self, call: RowId, open: bool) {
        if self.stale {
            return;
        }
        if let Some(at) = self.inlines.list.iter().position(|i| i.call == call) {
            self.set_open(at, open);
            return;
        }
        if let Some((anchor, row)) = self.child_row(call) {
            if !open {
                return;
            }
            let RowBody::Child(child) = &*row.body else {
                return;
            };
            let machine = if child.machine.is_empty() {
                Arc::clone(&self.machine)
            } else {
                Arc::clone(&child.machine)
            };
            let key = SessionKey {
                machine,
                id: Arc::clone(&child.key),
            };
            let salt = mix(hash_key(&key), call.0);
            self.inlines.actions.push(ChildAction::Follow(key.clone()));
            self.inlines.insert(Inline {
                call,
                key,
                anchor: Some(anchor),
                base: row.depth.saturating_add(1),
                len: 0,
                salt,
                applied: None,
                snap: None,
                dirty: false,
                open: true,
            });
            self.pending.news = true;
            self.pending.rows = true;
            return;
        }
        // the row may be one of an open child's own children.
        for inline in &self.inlines.list {
            let Some(applied) = &inline.applied else {
                continue;
            };
            let found = applied.rows.iter().find(|row| {
                matches!(&*row.body, RowBody::Child(_)) && remap(inline.salt, row.id) == call
            });
            if let Some(row) = found {
                self.inlines.actions.push(ChildAction::Forward {
                    session: inline.key.clone(),
                    call: row.id,
                    open,
                });
                return;
            }
        }
    }

    /// The `Child` row `call` of the parent's own rows, and where it is.
    fn child_row(&self, call: RowId) -> Option<(usize, Row)> {
        self.rows
            .iter()
            .enumerate()
            .find(|(_, row)| row.id == call && matches!(&*row.body, RowBody::Child(_)))
            .map(|(at, row)| (at, row.clone()))
    }

    fn set_open(&mut self, at: usize, open: bool) {
        if self.inlines.list[at].open == open {
            return;
        }
        let inline = &mut self.inlines.list[at];
        inline.open = open;
        self.pending.news = true;
        self.pending.rows = true;
        if open {
            // the rows come with the next snapshot.
            inline.dirty = inline.snap.is_some();
            inline.applied = None;
            return;
        }
        // the rows go; the child is followed on while it runs.
        let running = inline.snap.as_ref().is_none_or(|snap| snap.running);
        let (anchor, len) = (inline.anchor, inline.len);
        inline.len = 0;
        inline.applied = None;
        if let Some(anchor) = anchor {
            let first = self.inlines.view_pos(anchor) + 1;
            if let Some(view) = &mut self.inlines.view {
                view.splice(first..first + len, std::iter::empty());
            }
        }
        if !running {
            let key = self.inlines.remove(at).key;
            self.inlines.actions.push(ChildAction::Release(key));
        }
    }

    /// The child `key` published a snapshot.
    pub fn child_snapshot(&mut self, key: &SessionKey, snap: &Arc<SessionSnap>) {
        let Some(at) = self.inlines.first_slot(key) else {
            return;
        };
        let inline = &mut self.inlines.list[at];
        if inline
            .snap
            .as_ref()
            .is_some_and(|old| old.generation == snap.generation)
        {
            return;
        }
        inline.snap = Some(Arc::clone(snap));
        if inline.open {
            inline.dirty = true;
            self.pending.news = true;
            self.pending.rows = true;
        } else if !snap.running {
            // closed and done: nothing needs it.
            let key = self.inlines.remove(at).key;
            self.inlines.actions.push(ChildAction::Release(key));
        }
    }

    /// Closes every inlined child: the parent's tab went away.
    pub fn release_children(&mut self) {
        self.inlines.invalidate();
        for inline in self.inlines.list.drain(..) {
            self.inlines.actions.push(ChildAction::Release(inline.key));
        }
        self.inlines.view = None;
        self.pending.news = true;
        self.pending.rows = true;
    }

    /// What the follow task must do for the children, once.
    pub fn take_actions(&mut self) -> Vec<ChildAction> {
        std::mem::take(&mut self.inlines.actions)
    }

    /// Whether the children's rows are in the rows published.
    pub fn shows_children(&self) -> bool {
        self.inlines.shown()
    }

    /// The combined tree of the parent's rows and the open children's,
    /// brought up to date, and the regions that turn the last one into
    /// it. `rows_good` says the parent's own regions are in `changed`.
    /// Returns the tree and whether `changed` is a good list for it.
    pub(super) fn combined(&mut self, rows_good: bool) -> (Tree<Row>, bool) {
        if !self.inlines.shown() {
            self.inlines.view = None;
            return (self.rows.clone(), rows_good);
        }
        if self.inlines.view.is_some() && rows_good {
            let regions = std::mem::take(&mut self.changed);
            self.apply_parent_regions(&regions);
        } else {
            self.rebuild_combined();
        }
        self.splice_children();
        let Some(view) = &mut self.inlines.view else {
            return (self.rows.clone(), false);
        };
        let good = view.take_changes(&mut self.changed);
        (view.clone(), good)
    }

    /// Builds the combined tree from the parent's rows, finding each
    /// child's row again.
    fn rebuild_combined(&mut self) {
        let mut wanted: FxHashMap<RowId, usize> = FxHashMap::default();
        for (at, inline) in self.inlines.list.iter_mut().enumerate() {
            inline.anchor = None;
            inline.len = 0;
            inline.applied = None;
            inline.dirty = inline.snap.is_some();
            wanted.insert(inline.call, at);
        }
        for (at, row) in self.rows.iter().enumerate() {
            if let Some(&index) = wanted.get(&row.id) {
                let inline = &mut self.inlines.list[index];
                inline.anchor = Some(at);
                inline.base = row.depth.saturating_add(1);
            }
        }
        self.inlines.sort();
        let mut view = self.rows.clone();
        // start recording; this tree is new to a reader whatever it
        // records first.
        let mut scratch = Vec::new();
        view.take_changes(&mut scratch);
        self.inlines.view = Some(view);
    }

    /// Applies the regions the parent's own rows changed by, last first, so
    /// each region's old range is where the combined tree has it.
    fn apply_parent_regions(&mut self, regions: &[Change]) {
        for region in regions.iter().rev() {
            let (old, new) = (region.old.clone(), region.new.clone());
            let start = self.inlines.view_pos(old.start);
            let end = self.inlines.view_pos(old.end);
            // the children whose rows were in the range lose them, and are
            // found again in what replaces them.
            let mut lost: FxHashMap<RowId, usize> = FxHashMap::default();
            for (at, inline) in self.inlines.list.iter_mut().enumerate() {
                match inline.anchor {
                    Some(anchor) if old.contains(&anchor) => {
                        inline.anchor = None;
                        inline.len = 0;
                        inline.applied = None;
                        lost.insert(inline.call, at);
                    }
                    None => {
                        lost.insert(inline.call, at);
                    }
                    _ => {}
                }
            }
            let rows: Vec<Row> = self.rows.range(new.clone()).cloned().collect();
            if let Some(view) = &mut self.inlines.view {
                view.splice(start..end, rows.iter().cloned());
            }
            let delta = new.len().cast_signed() - old.len().cast_signed();
            for inline in &mut self.inlines.list {
                if let Some(anchor) = &mut inline.anchor
                    && *anchor >= old.end
                {
                    *anchor = anchor.saturating_add_signed(delta);
                }
            }
            if lost.is_empty() {
                continue;
            }
            // rows that are children again, at the start of the old range.
            for (index, row) in rows.iter().enumerate() {
                if let Some(&at) = lost.get(&row.id) {
                    let inline = &mut self.inlines.list[at];
                    inline.anchor = Some(old.start + index);
                    inline.base = row.depth.saturating_add(1);
                    inline.dirty = inline.snap.is_some();
                }
            }
        }
        if !regions.is_empty() {
            self.inlines.sort();
        }
    }

    /// Splices what the open children changed.
    fn splice_children(&mut self) {
        for at in 0..self.inlines.list.len() {
            let inline = &self.inlines.list[at];
            let (Some(anchor), true, true, Some(snap)) = (
                inline.anchor,
                inline.open,
                inline.dirty,
                inline.snap.as_ref(),
            ) else {
                continue;
            };
            let mut regions = Vec::new();
            match &inline.applied {
                Some(applied) => {
                    snap.changes_since(applied.generation, &applied.rows, &mut regions);
                }
                None => regions.push(Change {
                    old: 0..inline.len,
                    new: 0..snap.rows.len(),
                }),
            }
            let mut len = inline.len;
            // a status-only publish advances the child's generation without a splice.
            let first = (!regions.is_empty()).then(|| self.inlines.view_pos(anchor) + 1);
            if let (Some(first), Some(view)) = (first, &mut self.inlines.view) {
                for region in regions.iter().rev() {
                    let rows = inline.rows(&snap.rows, region.new.clone());
                    len = len - region.old.len() + rows.len();
                    view.splice(first + region.old.start..first + region.old.end, rows);
                }
            }
            let applied = Applied {
                generation: snap.generation,
                rows: snap.rows.clone(),
            };
            let inline = &mut self.inlines.list[at];
            inline.len = len;
            inline.applied = Some(applied);
            inline.dirty = false;
        }
    }
}
