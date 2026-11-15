//! One open session's feed: its follow, the last snapshot shown, the
//! surface over its rows, the folds, and the scroll anchor.
//!
//! The tab never reads a transcript: it loads the newest snapshot from
//! the session's slot when the slot's generation moved, diffs its rows
//! against the snapshot it showed, and tells the surface what changed. A
//! tab that is not active is not synced at all; when it comes back, one
//! diff covers every snapshot published meanwhile (the tree walks only
//! what differs, however many snapshots lie between).
//!
//! A background tab still shows a title and a status dot in the tab bar.
//! [`FeedTab::glance`] takes just those two facts from the newest
//! snapshot and gives the snapshot straight back to the hub, so the rows
//! of a background tab are neither diffed nor held.

use std::sync::Arc;

use ev_draw::text::TextStyle;
use ev_live::{Fold, Hub, SessionKey, SessionSnap, Slot, Status};
use ev_ui::surface::{Anchor, Change, Surface};
use ev_ui::{Context, Id, SurfaceView};

use super::model::{FeedList, Folds, convert, one};
use super::paint::FeedPrepare;
use crate::chrome::snapshot_dot;
use crate::text::ellipsize;
use crate::theme::Styles;

/// What the records say of the session when it opens.
#[derive(Clone, Debug, Default)]
pub struct Restore {
    /// Where the feed was scrolled to: a row and the row's offset. `None`
    /// follows the tail.
    pub anchor: Option<(u64, f32)>,
    /// The rows the reader opened although they default to closed.
    pub expanded: Vec<u64>,
    /// The rows the reader closed although they default to open.
    pub collapsed: Vec<u64>,
    /// The unsent message.
    pub draft: String,
}

/// One session open in a tab.
pub struct FeedTab {
    key: SessionKey,
    slot: Slot<SessionSnap>,
    snap: Arc<SessionSnap>,
    seen: u64,
    list: FeedList,
    view: SurfaceView<FeedList, FeedPrepare>,
    changes: Vec<Change>,
    live: Vec<ev_live::Change>,
    /// A recorded anchor whose row has not arrived yet.
    restore: Option<Anchor>,
    /// Whether the slot wakes the UI.
    watched: bool,
    /// The title and dot a background tab shows.
    glance_title: Arc<str>,
    glance_dot: u8,
    glance_settled: bool,
    glance_seen: u64,
    label: String,
    label_of: Option<Arc<str>>,
    label_width: f32,
    draft: String,
}

impl FeedTab {
    /// Opens the session's follow and builds its surface; `restore` says
    /// where to put the reader.
    pub fn open(
        hub: &Hub,
        cx: &Context,
        styles: Styles,
        key: &SessionKey,
        restore: &Restore,
    ) -> Self {
        let slot = hub.open(key.clone());
        let generation = slot.generation();
        let snap = slot.load();
        let folds = Folds {
            expanded: restore.expanded.iter().copied().collect(),
            collapsed: restore.collapsed.iter().copied().collect(),
        };
        let list = FeedList::new(snap.rows.clone(), Arc::new(folds));
        let prepare = Arc::new(FeedPrepare {
            styles,
            shapes: Arc::clone(&cx.shapes),
        });
        let mut surface = Surface::new(prepare, &cx.pool);
        surface.set_rows(
            list.clone(),
            &[Change {
                old: 0..0,
                new: 0..list.rows().len(),
            }],
        );
        let view = SurfaceView::new(Id::new("feed"), surface);
        let mut tab = Self {
            key: key.clone(),
            slot,
            glance_title: Arc::clone(&snap.title),
            glance_dot: snapshot_dot(&snap),
            glance_settled: settled(&snap),
            glance_seen: generation,
            snap,
            seen: generation,
            list,
            view,
            changes: Vec::with_capacity(16),
            live: Vec::with_capacity(16),
            restore: restore
                .anchor
                .map(|(id, offset)| Anchor::Row { id, offset }),
            watched: false,
            label: String::new(),
            label_of: None,
            label_width: 0.0,
            draft: restore.draft.clone(),
        };
        tab.view.set_line_height(40.0);
        let all = [Change {
            old: 0..0,
            new: 0..tab.list.rows().len(),
        }];
        tab.mirror(&all);
        tab.settle_restore();
        tab
    }

    /// Hands the surface the default fold of each row in `changes`, as
    /// the reader's folds modify it: the surface hides the rows under a
    /// folded one, so this is what makes a closed tool call show one line.
    fn mirror(&mut self, changes: &[Change]) {
        for change in changes {
            // a diff's first chunk depends on the row after it
            for index in change.new.start.saturating_sub(1)..change.new.end {
                let Some((id, default)) = self.list.default_at(index) else {
                    continue;
                };
                let folded = default != Fold::None && !self.list.is_open(id, default);
                let surface = self.view.surface_mut();
                if surface.is_folded(id) != folded {
                    surface.set_folded(id, folded);
                }
            }
        }
    }

    /// The session.
    pub fn key(&self) -> &SessionKey {
        &self.key
    }

    /// The slot the follow publishes to.
    pub fn slot(&self) -> &Slot<SessionSnap> {
        &self.slot
    }

    /// The snapshot shown.
    pub fn snapshot(&self) -> &Arc<SessionSnap> {
        &self.snap
    }

    /// The generation of the snapshot shown.
    pub fn seen(&self) -> u64 {
        self.seen
    }

    /// The surface's view, to declare and paint.
    pub fn view(&mut self) -> &mut SurfaceView<FeedList, FeedPrepare> {
        &mut self.view
    }

    /// Whether the slot holds something newer than what is shown.
    pub fn stale(&self) -> bool {
        self.slot.generation() != self.seen
    }

    /// Whether the slot holds something newer than the title and dot the
    /// tab shows.
    pub fn glance_stale(&self) -> bool {
        self.slot.generation() != self.glance_seen
    }

    /// Whether the tab's title may still arrive: the history is coming
    /// and no title came yet. A session that is live and has none keeps
    /// the made-up one, and is no longer watched.
    pub fn untitled(&self) -> bool {
        self.glance_title.is_empty() && !self.glance_settled
    }

    /// The dot's palette slot.
    pub fn dot(&self) -> u8 {
        self.glance_dot
    }

    /// Watches or stops watching the slot; the UI watches the slots it
    /// shows.
    pub fn set_watched(&mut self, watched: bool) {
        if self.watched != watched {
            self.watched = watched;
            self.slot.watch(watched);
        }
    }

    /// Whether the slot wakes the UI.
    pub fn watched(&self) -> bool {
        self.watched
    }

    /// Shows the slot's newest snapshot if it moved on, and hands the one
    /// it replaces back to the hub. Returns whether anything changed.
    pub fn sync(&mut self, hub: &Hub) -> bool {
        let generation = self.slot.generation();
        if generation == self.seen {
            return false;
        }
        let next = self.slot.load();
        self.seen = generation;
        if Arc::ptr_eq(&next, &self.snap) {
            return false;
        }
        next.changes_since(self.snap.generation, &self.snap.rows, &mut self.live);
        convert(
            &self.live,
            (self.snap.rows.len(), next.rows.len()),
            &mut self.changes,
        );
        let list = self.list.with_rows(next.rows.clone());
        self.list = list;
        if !self.changes.is_empty() {
            self.view
                .surface_mut()
                .set_rows(self.list.clone(), &self.changes);
            let changes = std::mem::take(&mut self.changes);
            self.mirror(&changes);
            self.changes = changes;
        }
        self.glance_title = Arc::clone(&next.title);
        self.glance_dot = snapshot_dot(&next);
        self.glance_settled = settled(&next);
        self.glance_seen = generation;
        let old = std::mem::replace(&mut self.snap, next);
        hub.retire(old);
        self.settle_restore();
        true
    }

    /// Takes the title and the dot from the newest snapshot without
    /// showing its rows: what a background tab needs.
    pub fn glance(&mut self, hub: &Hub) {
        let generation = self.slot.generation();
        if generation == self.glance_seen {
            return;
        }
        let next = self.slot.load();
        self.glance_seen = generation;
        self.glance_title = Arc::clone(&next.title);
        self.glance_dot = snapshot_dot(&next);
        self.glance_settled = settled(&next);
        hub.retire(next);
    }

    /// Puts the reader at the recorded anchor once its row exists; gives
    /// up when the session is live and the row never came (a reset, or a
    /// session that lost its history).
    fn settle_restore(&mut self) {
        let Some(Anchor::Row { id, .. }) = self.restore else {
            return;
        };
        if self.view.surface().row_top(id).is_some() {
            if let Some(anchor) = self.restore.take() {
                self.view.surface_mut().scroll_to(anchor);
            }
        } else if self.snap.status == Status::Live {
            self.restore = None;
        }
    }

    /// The scroll anchor, for the records: the recorded one while it
    /// waits for its row.
    pub fn anchor(&self) -> Anchor {
        self.restore.unwrap_or_else(|| self.view.surface().anchor())
    }

    /// The reader is not following the tail.
    pub fn scrolled_up(&self) -> bool {
        self.view.surface().anchor() != Anchor::Tail
    }

    /// Follows the tail again.
    pub fn jump_to_latest(&mut self) {
        self.restore = None;
        self.view.surface_mut().scroll_to(Anchor::Tail);
    }

    /// What the reader chose to open or close.
    pub fn folds(&self) -> Arc<Folds> {
        Arc::clone(self.list.folds())
    }

    /// The reader's draft, as the records had it.
    pub fn restored_draft(&self) -> &str {
        &self.draft
    }

    /// Toggles the fold of the row at `index` when it can fold; returns
    /// the row's id and whether it is open now.
    pub fn toggle(&mut self, index: usize) -> Option<(u64, bool)> {
        let (id, default) = self.list.foldable_at(index)?;
        let open = !self.list.is_open(id, default);
        let folds = self.list.folds().with(id, default, open)?;
        self.list = self.list.with_folds(folds);
        let surface = self.view.surface_mut();
        // the row draws again (its chevron), the rows under it come or go
        surface.set_rows(self.list.clone(), &[one(index)]);
        surface.set_folded(id, !open);
        Some((id, open))
    }

    /// Cuts the title to `width` for the tab bar; it is cut again only
    /// when the title or the width changed.
    pub fn refresh_label(&mut self, cx: &Context, style: TextStyle, width: f32) {
        let same = self
            .label_of
            .as_ref()
            .is_some_and(|t| Arc::ptr_eq(t, &self.glance_title))
            && (self.label_width - width).abs() < f32::EPSILON;
        if same {
            return;
        }
        let fallback;
        let title: &str = if self.glance_title.is_empty() {
            fallback = format!("Session {}", short(&self.key.id));
            &fallback
        } else {
            &self.glance_title
        };
        self.label = ellipsize(&cx.shapes, &*cx.shaper, title, style, width).into_owned();
        self.label_of = Some(Arc::clone(&self.glance_title));
        self.label_width = width;
    }

    /// The title as the tab bar shows it.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Releases the follow: the slot is no longer watched and the hub may
    /// keep the follow warm for a reopen.
    pub fn release(mut self, hub: &Hub) {
        self.set_watched(false);
        hub.close(&self.key);
        hub.retire(self.snap);
    }
}

/// The follow has said all it will about the session's title: it is
/// live, or it will not come.
fn settled(snap: &SessionSnap) -> bool {
    !matches!(snap.status, Status::Connecting | Status::Replaying)
}

/// The first eight characters of an id.
pub fn short(id: &str) -> &str {
    let end = id.char_indices().nth(8).map_or(id.len(), |(at, _)| at);
    &id[..end]
}
