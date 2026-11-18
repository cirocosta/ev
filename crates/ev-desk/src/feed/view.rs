//! One open session's feed: its follow, the last snapshot shown, the
//! surface over its rows, the folds, and the scroll anchor.
//!
//! **The reader's place.** The feed does not follow new output (see
//! `docs/ev-view/feed.md`, "Reading position and live output"). When the
//! session opens, the view scrolls once to the reader's latest message,
//! unless the records saved a position or the reader already scrolled.
//! After that, new rows and streaming text leave the place where it is:
//! the surface is never left on its `Tail` anchor (which sticks to the
//! end), so [`FeedTab::after_paint`] turns a `Tail` that a scroll to the
//! end made into the row at the bottom of the view. "Jump to latest"
//! scrolls to the end and, like a send, starts following it:
//! [`FeedTab::follow_latest`] keeps the `Tail` until the reader scrolls
//! up. Reaching the end by scrolling by hand does not follow.
//!
//! The tab never reads a transcript: it loads the newest snapshot from
//! the session's slot when the slot's generation moved, diffs its rows
//! against the snapshot it showed, and tells the surface what changed. A
//! tab that is not active is not synced at all; when it comes back, one
//! diff covers every snapshot published meanwhile (the tree walks only
//! what differs, however many snapshots lie between). A diff of more
//! than [`CATCH_UP_ROWS`] rows is not taken in a frame: a worker builds
//! the rows and the frame after it swaps them in (`catch_up`).
//!
//! A background tab still shows a title and a status dot in the tab bar.
//! [`FeedTab::glance`] takes just those two facts from the newest
//! snapshot and gives the snapshot straight back to the hub, so the rows
//! of a background tab are neither diffed nor held.

use std::sync::Arc;

use ev_draw::geom::{Point, Rect};
use ev_live::row::model::Role;
use ev_live::{Hub, RowBody, SessionKey, SessionSnap, Slot, Status};
use ev_ui::surface::{Anchor, Change, Surface, SurfaceHit};
use ev_ui::{Align, Context, FrameRequest, Id, Sizing, Style, SurfaceView, Ui};
use rustc_hash::{FxHashMap, FxHashSet};

use super::model::{FeedList, Folds, Waits, convert, one};
use super::{copy, paint::FeedPrepare};
use crate::chrome::composer::Composer;
use crate::chrome::controls::{self, Button, Kind};
use crate::chrome::snapshot_dot;
use crate::pictures::Pictures;
use crate::theme::Styles;

mod catch_up;
mod cuts;
mod finding;
mod pictures;

pub use catch_up::CATCH_UP_ROWS;
#[cfg(feature = "probe")]
pub use catch_up::CatchGate;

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
    /// Compact was on when the folds were chosen.
    pub compact: bool,
    /// The images that were above the box.
    pub attachments: Vec<crate::record::workbench::SavedChip>,
}

struct CodeHeader {
    id: u64,
    index: usize,
    local: Rect,
    declared: Option<Rect>,
}

impl CodeHeader {
    /// The header's float rectangle relative to the feed, when fully visible.
    fn position(&self, row: Rect, area: Rect) -> Option<Rect> {
        let x = row.x - area.x + self.local.x;
        let y = row.y - area.y + self.local.y;
        (x >= 0.0
            && y >= 0.0
            && x + self.local.w <= area.w
            && y + self.local.h <= area.h
            && row.h >= self.local.y + self.local.h)
            .then_some(Rect::new(x, y, self.local.w, self.local.h))
    }
}

/// One session open in a tab.
// independent switches of the view, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub struct FeedTab {
    key: SessionKey,
    slot: Slot<SessionSnap>,
    snap: Arc<SessionSnap>,
    seen: u64,
    list: FeedList,
    /// The session was seen live and open: its history was opened, as
    /// the old viewer opens it at the live frame, which a session that
    /// is closed already never gets.
    live_seen: bool,
    view: SurfaceView<FeedList, FeedPrepare>,
    changes: Vec<Change>,
    live: Vec<ev_live::Change>,
    /// A recorded anchor whose row has not arrived yet.
    restore: Option<Anchor>,
    /// The first row of the latest answer: never cut.
    latest: Option<u64>,
    /// First rows of answers that were the latest while the reader was
    /// here: they start open.
    sticky: FxHashSet<u64>,
    /// The answers' rows that were judged, with the width they were
    /// judged at.
    judged: FxHashMap<u64, u32>,
    /// Folds of groups that the records kept from the other Compact
    /// setting: each is dropped when its row arrives.
    stale: FxHashSet<u64>,
    /// Whether the slot wakes the UI.
    watched: bool,
    /// The dot a background tab shows.
    glance_dot: u8,
    /// Whether the journal is still replaying and has no first input title.
    glance_untitled: bool,
    glance_seen: u64,
    /// The snapshot generation paired with the title and dot on screen.
    glance_generation: u64,
    /// The title the tab bar shows, whole: the bar cuts it to its room.
    label: String,
    /// The text field, drafts and requests of the session.
    pub composer: Composer,
    /// The `Child` rows whose sessions are shown inside this feed.
    pub inline_open: std::collections::HashSet<u64>,
    /// The view still places the reader at their latest message when
    /// rows arrive: nothing saved a position and the reader has not
    /// scrolled.
    placing: bool,
    /// How many rows of the feed placing has read, in all.
    place_reads: u64,
    /// A row to scroll to in the next frame (a link to a shell run).
    reveal: Option<u64>,
    /// The end of the feed is below the view.
    end_below: bool,
    /// The code headers whose chunks the visible surface presented.
    code_headers: Vec<CodeHeader>,
    /// The reader sent a message and has not scrolled away since: the
    /// surface stays on its `Tail` anchor.
    following: bool,
    /// The message under the pointer, which shows its controls.
    hovered: Option<Hovered>,
    /// The "Search this chat" field and what it found, while it shows.
    search: Option<super::search::Search>,
    /// A worker that builds the rows of a snapshot that changed many.
    catch: Option<catch_up::CatchUp>,
    /// What the surface prepares with, for a worker's surface.
    prepare: Arc<FeedPrepare>,
    /// The prepare pool, for a worker's surface.
    pool: Arc<ev_ui::surface::Pool>,
    /// Wakes the window when a worker is done.
    waker: ev_host::Waker,
    /// A build failed: the next snapshot is taken here, whatever it
    /// changes.
    inline_once: bool,
    /// The generation the replay's rule left waiting for more rows: sync
    /// does nothing more until the slot moves past it.
    waited: Option<u64>,
    /// The session's newest snapshot while the one shown stands in for
    /// rows a worker builds (a warm open): its facts are the session's.
    facts: Option<Arc<SessionSnap>>,
    facts_seen: u64,
    pub(crate) seen_at: Option<i64>,
    pub(crate) find_area: Option<ev_draw::geom::Rect>,
    /// A test's hold on the catch-up builds.
    #[cfg(feature = "probe")]
    gate: Option<catch_up::CatchGate>,
}

/// A message the pointer is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hovered {
    /// The message's first row.
    pub head: u64,
    /// A row of the message, to find it again in a newer snapshot.
    pub at: usize,
    /// Whose message it is.
    pub role: Role,
}

impl FeedTab {
    /// Opens the session's follow and builds its surface; `restore` says
    /// where to put the reader.
    #[allow(clippy::too_many_lines)] // one literal of the tab's fields
    pub fn open(
        hub: &Hub,
        cx: &Context,
        styles: Styles,
        pictures: &Arc<Pictures>,
        key: &SessionKey,
        restore: &Restore,
        compact: bool,
    ) -> Self {
        let slot = hub.open(key.clone());
        // one read of the pair: a publish between a load and a separate
        // read of the generation would leave the tab taking an old
        // snapshot for the newest
        let (published, newest) = slot.load_with_generation();
        // a long session whose follow is already warm: its rows are taken
        // as a catch-up is, off the frame (see `catch_up`), from an empty
        // tab whose first sync starts the worker
        let warm = published.rows.len() > CATCH_UP_ROWS;
        let (snap, generation) = if warm {
            (Arc::new(SessionSnap::connecting(Arc::clone(&key.id))), 0)
        } else {
            (Arc::clone(&published), newest)
        };
        let folds = Folds {
            expanded: restore.expanded.iter().copied().collect(),
            collapsed: restore.collapsed.iter().copied().collect(),
        };
        let stale: FxHashSet<u64> = if restore.compact == compact {
            FxHashSet::default()
        } else {
            folds
                .expanded
                .iter()
                .chain(&folds.collapsed)
                .copied()
                .collect()
        };
        let mut stale = stale;
        let live_seen = opened_live(&snap);
        let mut list = FeedList::new(snap.rows.clone(), Arc::new(folds))
            .with_compact(compact)
            .with_history_folded(!live_seen && snap.closed);
        list = drop_stale(&list, &mut stale, std::iter::once(0..list.rows().len())).unwrap_or(list);
        let prepare = Arc::new(FeedPrepare {
            document: false,
            styles,
            shapes: Arc::clone(&cx.shapes),
            pictures: Arc::clone(pictures),
            session: key.clone(),
            edge: None,
        });
        let mut surface = Surface::new(Arc::clone(&prepare), &cx.pool);
        surface.set_rows(
            list.clone(),
            &[Change {
                old: 0..0,
                new: 0..list.rows().len(),
            }],
        );
        let mut view = SurfaceView::new(Id::new("feed"), surface);
        view.set_describe(describe);
        let mut tab = Self {
            key: key.clone(),
            glance_dot: 0,
            glance_untitled: false,
            glance_seen: 0,
            glance_generation: 0,
            slot,
            snap,
            seen: generation,
            list,
            live_seen,
            view,
            changes: Vec::with_capacity(16),
            live: Vec::with_capacity(16),
            restore: restore
                .anchor
                .map(|(id, offset)| Anchor::Row { id, offset }),
            stale,
            latest: None,
            sticky: FxHashSet::default(),
            judged: FxHashMap::default(),
            watched: false,
            label: String::new(),
            composer: Composer::restored(&restore.draft, &restore.attachments),
            inline_open: std::collections::HashSet::new(),
            placing: restore.anchor.is_none(),
            place_reads: 0,
            reveal: None,
            end_below: false,
            code_headers: Vec::new(),
            following: false,
            hovered: None,
            search: None,
            catch: None,
            inline_once: false,
            waited: None,
            facts: None,
            facts_seen: 0,
            seen_at: None,
            find_area: None,
            #[cfg(feature = "probe")]
            gate: None,
            prepare,
            pool: Arc::clone(&cx.pool),
            waker: cx.waker.clone(),
        };
        tab.view.set_line_height(40.0);
        tab.update_glance(&published, newest);
        let all = [Change {
            old: 0..0,
            new: 0..tab.list.rows().len(),
        }];
        tab.mirror(&all);
        tab.track_latest();
        let all = tab.list.rows().len();
        tab.recut(std::slice::from_ref(&(0..all)));
        // nothing is on screen yet: the surface lays out at its first
        // paint, and the tab's first frame is asked for by whoever opens it
        tab.settle_restore(&mut NoFrame);
        tab.place(&mut NoFrame);
        // the facts the header shows until the rows are in
        tab.facts = warm.then(|| Arc::clone(&published));
        hub.retire(published);
        tab
    }

    /// Hands the surface the default fold of each row in `changes`, as
    /// the reader's folds modify it: the surface hides the rows under a
    /// folded one, so this is what makes a closed tool call show one line.
    fn mirror(&mut self, changes: &[Change]) {
        for change in changes {
            // a diff's first chunk depends on the row after it
            for index in change.new.start.saturating_sub(1)..change.new.end {
                let Some(fold) = self.list.fold_at(index) else {
                    // a row that cannot fold (any more) hides nothing
                    if let Some(row) = self.list.rows().get(index)
                        && self.view.surface().is_folded(row.id.0)
                    {
                        self.view.surface_mut().set_folded(row.id.0, false);
                    }
                    continue;
                };
                let surface = self.view.surface_mut();
                if surface.is_folded(fold.id) == fold.open {
                    surface.set_folded(fold.id, !fold.open);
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

    /// The snapshot to read the session's facts from (title, model and
    /// effort, status, controller, what waits, the plan): the one shown,
    /// or the newest owner facts while a secondary view shows or a worker
    /// builds the feed rows. [`snapshot`](Self::snapshot) is the retained
    /// snapshot whose rows the feed surface presents.
    pub fn facts(&self) -> &Arc<SessionSnap> {
        self.facts.as_ref().unwrap_or(&self.snap)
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
        if self.catching() {
            return self.catch_ready();
        }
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
        self.glance_untitled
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
    pub fn sync(&mut self, hub: &Hub, cx: &mut impl FrameRequest) -> bool {
        // a worker builds the rows (see `catch_up`): its answer, if it is
        // in, or nothing until it is
        if let Some(changed) = self.take_catch_up(hub, cx) {
            return changed;
        }
        let newest = self.slot.generation();
        // a generation already judged to wait for more rows: nothing to
        // do until the slot moves on (no load, no diff)
        if newest == self.seen || self.waited == Some(newest) {
            return false;
        }
        let (next, generation) = self.slot.load_with_generation();
        if Arc::ptr_eq(&next, &self.snap) {
            self.seen = generation;
            return false;
        }
        next.changes_since(self.snap.generation, &self.snap.rows, &mut self.live);
        convert(
            &self.live,
            (self.snap.rows.len(), next.rows.len()),
            &mut self.changes,
        );
        let mut list = self.list.with_rows(next.rows.clone());
        self.live_seen |= opened_live(&next);
        if !self.live_seen && next.closed && !list.history_folded() {
            // the session closed before it was ever live: every turn
            // folds to its line
            list = list.with_history_folded(true);
            // rare, and every turn head changes: the whole list is the
            // change
            self.changes.clear();
            self.changes.push(Change {
                old: 0..self.snap.rows.len(),
                new: 0..list.rows().len(),
            });
        }
        let size: usize = self
            .changes
            .iter()
            .map(|c| c.new.len().max(c.old.len()))
            .sum();
        let inline_once = std::mem::take(&mut self.inline_once);
        if size > catch_up::CATCH_UP_ROWS && !inline_once {
            // a worker builds every row, not only the changed ones: while
            // the history still arrives, it starts when the rows to take
            // are as many as the rows shown, so the builds double in size
            // and a replay of n rows costs it about 2n rows in all
            let wait = !settled(&next) && size < self.list.rows().len();
            self.waited = wait.then_some(generation);
            if wait || self.start_catch_up(&next, generation, &list) {
                // the rows shown stay those of the snapshot shown until
                // the worker's are in
                hub.retire(next);
                return false;
            }
        }
        self.seen = generation;
        list = drop_stale(
            &list,
            &mut self.stale,
            self.changes.iter().map(|c| c.new.clone()),
        )
        .unwrap_or(list);
        self.list = list;
        if !self.changes.is_empty() {
            self.view
                .surface_mut()
                .set_rows(self.list.clone(), &self.changes);
            let changes = std::mem::take(&mut self.changes);
            self.mirror(&changes);
            self.track_latest();
            let touched: Vec<_> = changes.iter().map(|c| c.new.clone()).collect();
            self.recut(&touched);
            self.changes = changes;
        }
        self.update_glance(&next, generation);
        self.search_stale();
        let old = std::mem::replace(&mut self.snap, next);
        hub.retire(old);
        if let Some(facts) = self.facts.take() {
            hub.retire(facts);
        }
        #[cfg(feature = "probe")]
        self.trace_taken();
        self.settle_restore(cx);
        self.place(cx);
        true
    }

    /// Notes that the window took the snapshot shown (`ev_live::trace`).
    #[cfg(feature = "probe")]
    pub(super) fn trace_taken(&self) {
        if ev_live::trace::on() {
            let session = ev_live::trace::session(&self.key.id);
            let now = std::time::Instant::now();
            ev_live::trace::mark(
                ev_live::trace::Hop::Taken,
                session,
                self.snap.generation,
                0,
                now,
            );
        }
    }

    /// Takes the title and the dot from the newest snapshot without
    /// showing its rows: what a background tab needs.
    pub fn glance(&mut self, hub: &Hub) {
        if self.slot.generation() == self.glance_seen {
            return;
        }
        let (next, generation) = self.slot.load_with_generation();
        self.update_glance(&next, generation);
        hub.retire(next);
    }

    /// Takes owner facts without adopting rows into the feed surface.
    pub(crate) fn sync_facts(&mut self, hub: &Hub) {
        let generation = self.slot.generation();
        if generation == self.facts_seen || generation == self.seen {
            return;
        }
        let (next, generation) = self.slot.load_with_generation();
        self.facts_seen = generation;
        self.update_glance(&next, generation);
        if let Some(previous) = self.facts.replace(next) {
            hub.retire(previous);
        }
    }

    pub(crate) fn facts_stale(&self, details: bool) -> bool {
        let generation = self.slot.generation();
        if generation == self.facts_seen || generation == self.seen {
            return false;
        }
        let next = self.slot.load();
        let shown = self.facts();
        next.running != shown.running
            || next.resolved_title() != shown.resolved_title()
            || (details
                && (!Arc::ptr_eq(&next.facts, &shown.facts)
                    || !Arc::ptr_eq(&next.summary, &shown.summary)
                    || next.closed != shown.closed
                    || next.status != shown.status
                    || next.totals != shown.totals
                    || next.controller != shown.controller
                    || !Arc::ptr_eq(&next.model, &shown.model)
                    || !Arc::ptr_eq(&next.effort, &shown.effort)
                    || !Arc::ptr_eq(&next.title, &shown.title)
                    || !Arc::ptr_eq(&next.activity, &shown.activity)
                    || next.question.is_some() != shown.question.is_some()
                    || next.approval.is_some() != shown.approval.is_some()))
    }

    /// Puts the reader at the recorded anchor once its row exists; gives
    /// up when the session is live and the row never came (a reset, or a
    /// session that lost its history).
    fn settle_restore(&mut self, cx: &mut impl FrameRequest) {
        let Some(Anchor::Row { id, .. }) = self.restore else {
            return;
        };
        if self.view.surface().row_top(id).is_some() {
            if let Some(anchor) = self.restore.take() {
                self.view.scroll_to(cx, anchor);
            }
        } else if self.snap.status == Status::Live {
            // the saved place is gone: place the reader as a new one
            self.restore = None;
            self.placing = true;
        }
    }

    /// Scrolls to the reader's latest message while the view still
    /// places: rows arrive in a replay, and each batch may bring a later
    /// message. It ends when the session is live, or when the reader
    /// scrolled.
    fn place(&mut self, cx: &mut impl FrameRequest) {
        if !self.placing || self.restore.is_some() {
            return;
        }
        // the reader's scroll ends placing where it happens (the wheel,
        // the keys, a jump, a search): the surface's own re-anchoring is
        // not one, a view clamped to the end of the rows that have
        // arrived so far moves its anchor to another row
        // the data plane keeps the first row of the newest user message as
        // it derives rows, so placing reads no row of the feed; a feed
        // with no user message places at its first row
        let id = if let Some(id) = self.snap.latest_user_row {
            Some(id.0)
        } else {
            self.place_reads += 1;
            self.list.rows().get(0).map(|r| r.id.0)
        };
        if let Some(id) = id {
            let anchor = Anchor::Row { id, offset: 0.0 };
            self.view.scroll_to(cx, anchor);
        }
        if self.snap.status == Status::Live && id.is_some() {
            self.placing = false;
        }
    }

    /// How many rows of the feed placing has read since the tab opened:
    /// none while the snapshot says where the newest user message is.
    pub fn place_reads(&self) -> u64 {
        self.place_reads
    }

    /// The reader scrolled: the view no longer places them.
    pub fn reader_scrolled(&mut self) {
        self.placing = false;
        self.restore = None;
    }

    /// What follows a paint: whether the end of the feed lies below the
    /// view, and the end of `Tail` (see the module's note). Returns
    /// whether the first changed, which the pill "Jump to latest" shows.
    pub fn after_paint(&mut self, view: ev_draw::geom::Rect) -> bool {
        let below = self
            .view
            .layout()
            .is_some_and(|l| l.scroll + view.h < l.content_height - 1.0);
        let changed = below != self.end_below;
        self.end_below = below;
        let surface = self.view.surface_mut();
        // a reader who scrolled up left the tail: the follow ends there
        self.following &= surface.anchor() == Anchor::Tail;
        if !self.following && surface.anchor() == Anchor::Tail {
            let bottom = ev_draw::geom::Point::new(view.x + 2.0, view.y + view.h - 2.0);
            let anchor = surface
                .hit(bottom)
                .and_then(|hit| {
                    let top = surface.row_top(hit.id)?;
                    Some(Anchor::Row {
                        id: hit.id,
                        offset: top - view.y,
                    })
                })
                .or_else(|| {
                    // the content is shorter than the view: its top
                    self.list.rows().get(0).map(|r| Anchor::Row {
                        id: r.id.0,
                        offset: 0.0,
                    })
                });
            if let Some(anchor) = anchor {
                surface.scroll_to(anchor);
            }
        }
        // answers that were laid out may be taller than their preview
        let headers_changed = self.track_code_headers();
        self.judge_answers(view.w) || changed || headers_changed
    }

    fn track_code_headers(&mut self) -> bool {
        let surface = self.view.surface();
        let area = surface.shown_viewport();
        let visible = surface.shown_rows().filter_map(|shown| {
            let header = CodeHeader {
                id: shown.id,
                index: shown.index,
                local: shown.chunk?.hit_rect(copy::CODE_HEADER)?,
                declared: None,
            };
            let position = header.position(shown.rect, area);
            Some((header, position))
        });
        let mut count = 0;
        let mut changed = false;
        for (mut header, position) in visible {
            if let Some(previous) = self.code_headers.get_mut(count) {
                changed |= previous.id != header.id
                    || previous.local != header.local
                    || previous.declared != position;
                if previous.id == header.id {
                    header.declared = previous.declared;
                }
                *previous = header;
            } else {
                self.code_headers.push(header);
                changed = true;
            }
            count += 1;
        }
        changed |= self.code_headers.len() != count;
        self.code_headers.truncate(count);
        changed
    }

    /// Declares the code headers in the active feed and copies the block
    /// associated with an activation from the same presented session.
    pub(crate) fn copy_code_controls(&mut self, ui: &mut Ui, styles: &Styles) {
        let feed = Id::new("feed");
        let Some(area) = ui.rect(feed) else { return };
        let surface = self.view.surface();
        let rows = self.list.rows();
        let mut copy_at: Option<(usize, usize)> = None;
        for header in &mut self.code_headers {
            let id = header.id;
            header.declared = None;
            if surface.row_content_top(id).is_none() {
                continue;
            }
            let Some((at, row_rect)) = surface.row_index(id).zip(surface.row_rect(id)) else {
                continue;
            };
            if !rows
                .get(at)
                .is_some_and(|row| row.id.0 == id && copy::code_head(&row.body))
            {
                continue;
            }
            let Some(rect) = header.position(row_rect, area) else {
                continue;
            };
            header.declared = Some(rect);
            let anchor = ev_ui::Anchor::Inside {
                id: feed,
                x: Align::Start,
                y: Align::Start,
                offset: Point::new(rect.x, rect.y),
            };
            let style = Style::row().size(Sizing::Fixed(rect.w), Sizing::Fixed(rect.h));
            ui.floating_control(Id::new("code-copy").with(id), anchor, feed, &style, |ui| {
                let button = Button {
                    truncate: true,
                    ..Button::new(Kind::Ghost, "Copy code")
                };
                let control = Id::new("copy");
                if controls::button(ui, styles, None, control, button)
                    && let Some(order) = ui.last_click_order(control)
                    && copy_at.is_none_or(|(last, _)| order > last)
                    && surface.hit_is_current(&SurfaceHit {
                        index: header.index,
                        id,
                        present: true,
                        hit: Some(copy::CODE_HEADER),
                        local: Point::default(),
                    })
                {
                    copy_at = Some((order, at));
                }
            });
        }
        if let Some((_, at)) = copy_at
            && let Some(text) = copy::code_text(rows, at)
        {
            ui.clipboard_set(&text);
        }
    }

    /// The scroll anchor, for the records: the recorded one while it
    /// waits for its row.
    pub fn anchor(&self) -> Anchor {
        self.restore.unwrap_or_else(|| self.view.surface().anchor())
    }

    /// The end of the feed is out of view: the pill "Jump to latest"
    /// shows.
    pub fn end_below(&self) -> bool {
        self.end_below
    }

    /// The reader pressed "Jump to latest": shows the end and follows it,
    /// as a send does, because the end moves while a turn streams.
    pub fn jump_to_latest(&mut self, cx: &mut impl FrameRequest) {
        self.follow_latest();
        cx.request_frame();
    }

    /// The reader sent a message: shows the end of the feed, where the
    /// message and its answer arrive, wherever the reader was reading,
    /// and follows it from there until the reader scrolls away. Following
    /// is the reader's intent, never granted by merely reaching the end.
    pub fn follow_latest(&mut self) {
        self.restore = None;
        self.placing = false;
        self.following = true;
        self.view.surface_mut().scroll_to(Anchor::Tail);
    }

    /// The view keeps the end of the feed on screen as rows come, shrink
    /// and grow.
    pub fn following(&self) -> bool {
        self.following
    }

    /// Shows the row `id` (a call a list of the details panel names):
    /// scrolls the minimum that reveals it, unfolding the rows above it,
    /// and leaves a place the feed was waiting to restore. Nothing
    /// happens for a row the feed does not have.
    pub fn jump_to_row(&mut self, id: u64, cx: &mut impl FrameRequest) {
        self.restore = None;
        self.placing = false;
        // the folds that hide it open through the reader's folds, as
        // clicks would: the list stays what says what is open, so a
        // catch-up built meanwhile is dropped and one built later keeps
        // them open
        if let Some(index) = self.view.surface().row_index(id) {
            self.open_to(index);
        }
        self.view.reveal(cx, id);
    }

    /// Opens every folded row above the row at `index` that hides it (the
    /// group and the call it sits under), as a click on each would, and
    /// returns the row's id. For scripted views and screenshots.
    pub fn open_to(&mut self, index: usize) -> Option<u64> {
        use ev_ui::surface::{Row as _, RowList as _};
        // the nesting the surface hides by: the tail of a cut message and
        // the later chunks of a result sit one level deeper than their row
        let target = self.list.get(index)?;
        let (id, mut depth) = (target.id(), target.depth());
        let mut at = index;
        while depth > 0 && at > 0 {
            at -= 1;
            let Some(row) = self.list.get(at) else {
                break;
            };
            if row.depth() < depth {
                depth = row.depth();
                if self.list.fold_at(at).is_some_and(|f| !f.open) {
                    self.toggle(at);
                }
            }
        }
        Some(id)
    }

    /// Whether the row at `index` is open (`None`: it does not fold).
    pub fn fold_open(&self, index: usize) -> Option<bool> {
        self.list.fold_at(index).map(|f| f.open)
    }

    /// The row at `index` of the snapshot the view shows.
    pub fn row(&self, index: usize) -> Option<ev_live::Row> {
        self.list.rows().get(index).cloned()
    }

    /// Notes the row the pointer is over (`over`, an index of the
    /// snapshot shown), or that the pointer is on the message's controls
    /// (`hot`), which keeps the message hovered. Returns the message
    /// whose controls show.
    pub fn track_hover(&mut self, over: Option<usize>, hot: bool) -> Option<&Hovered> {
        let found = over.and_then(|at| {
            let (range, role) = self.message(at)?;
            let head = self.list.rows().get(range.start)?.id.0;
            Some(Hovered { head, at, role })
        });
        if found.is_some() {
            self.hovered = found;
        } else if over.is_some() || !hot {
            // on a row that is no message, or off the feed and the controls
            self.hovered = None;
        }
        self.hovered.as_ref()
    }

    /// The window rectangle of the first row of the message `hovered`
    /// names, as far as it is laid out.
    pub fn head_rect(&self, hovered: &Hovered) -> Option<ev_draw::geom::Rect> {
        let (range, _) = self.message(hovered.at)?;
        self.view
            .surface()
            .row_rect(self.list.rows().get(range.start)?.id.0)
    }

    /// What answering the approval that waits asks of the reader, one
    /// fact a line (or none): the row of the approval paints again when
    /// it changes.
    pub fn set_approval_note(&mut self, note: Option<&str>) {
        let note = if self.list.note().map(|n| &**n) == note {
            self.list.note().cloned()
        } else {
            note.map(Into::into)
        };
        self.set_waits(Waits {
            approval: self.snap.approval_row,
            question: self.snap.question_row,
            busy: self.list.waits().busy,
            note,
            ..Waits::default()
        });
    }

    pub(crate) fn set_waits(&mut self, waits: Waits) {
        let old = self.list.waits().targets();
        let next = waits.targets();
        let Some(list) = self.list.with_waits(waits) else {
            return;
        };
        let mut indices: Vec<_> = old
            .into_iter()
            .chain(next)
            .flatten()
            .filter_map(|id| self.view.surface().row_index(id.0))
            .collect();
        indices.sort_unstable();
        indices.dedup();
        let changes: Vec<_> = indices.into_iter().map(one).collect();
        self.list = list;
        self.view
            .surface_mut()
            .set_rows(self.list.clone(), &changes);
    }

    /// The row's place in a cut message, if it is in one.
    pub fn clip_of(&self, id: u64) -> Option<super::clip::Clip> {
        self.list.clips().get(id).copied()
    }

    /// The index of the cut row of the message the row at `index` is in.
    pub fn cut_row(&self, index: usize) -> Option<usize> {
        self.list.cut_of(index)
    }

    /// The index of the first chunk of the result the chunk at `index`
    /// belongs to: the row whose fold shows the later chunks.
    pub fn head_of_chunks(&self, index: usize) -> usize {
        let rows = self.list.rows();
        let mut at = index;
        while at > 0
            && rows.get(at).is_some_and(|r| {
                matches!(&*r.body, RowBody::Output(o) if o.more)
                    || matches!(&*r.body, RowBody::Diff(d) if d.more)
            })
        {
            at -= 1;
        }
        at
    }

    /// The message the row at `index` is in: its rows and its role.
    pub fn message(&self, index: usize) -> Option<(std::ops::Range<usize>, Role)> {
        super::paint::message::message_at(self.list.rows(), index)
    }

    /// What copying the message of `range` puts on the clipboard.
    pub fn message_source(&self, range: std::ops::Range<usize>, role: Role) -> String {
        super::paint::message::source(self.list.rows(), range, role)
    }

    /// Whether the row at `index` is an activity group that is closed.
    pub fn is_closed_group(&self, index: usize) -> bool {
        self.list.fold_at(index).is_some_and(|fold| {
            !fold.open
                && self
                    .list
                    .rows()
                    .get(index)
                    .is_some_and(|r| matches!(&*r.body, RowBody::Group(_)))
        })
    }

    /// Compact changed: every group follows the new default and the
    /// reader's folds of groups are dropped.
    pub fn set_compact(&mut self, compact: bool) {
        self.regroup(compact, |_, _| {});
    }

    /// The reader opened the group `opened` while Compact was on, which
    /// turns Compact off: every other group stays as collapsed as it was.
    pub fn release_compact(&mut self, opened: Option<u64>) {
        self.regroup(false, |folds, id| {
            if Some(id) != opened {
                folds.collapsed.insert(id);
            }
        });
    }

    /// Gives every group of the snapshot shown `edit` over cleared folds
    /// and the new Compact default, and tells the surface.
    fn regroup(&mut self, compact: bool, mut edit: impl FnMut(&mut Folds, u64)) {
        let mut folds = (**self.list.folds()).clone();
        let mut changes = Vec::new();
        for (at, row) in self.list.rows().iter().enumerate() {
            if matches!(&*row.body, RowBody::Group(_)) {
                folds.expanded.remove(&row.id.0);
                folds.collapsed.remove(&row.id.0);
                edit(&mut folds, row.id.0);
                changes.push(one(at));
            }
        }
        self.stale.clear();
        self.list = self.list.with_compact(compact).with_folds(folds);
        if !changes.is_empty() {
            self.view
                .surface_mut()
                .set_rows(self.list.clone(), &changes);
            self.mirror(&changes);
        }
    }

    /// What the reader chose to open or close.
    pub fn folds(&self) -> Arc<Folds> {
        Arc::clone(self.list.folds())
    }

    /// Toggles the fold of the row at `index` when it can fold; returns
    /// the row's id and whether it is open now.
    pub fn toggle(&mut self, index: usize) -> Option<(u64, bool)> {
        let fold = self.list.fold_at(index)?;
        let open = !fold.open;
        let folds = self.list.folds().with(fold.key, fold.default, open)?;
        self.list = self.list.with_folds(folds);
        let surface = self.view.surface_mut();
        // the row draws again (its chevron), the rows under it come or go
        let span = self.list.span_at(index);
        surface.set_rows(
            self.list.clone(),
            &[Change {
                old: span.clone(),
                new: span,
            }],
        );
        surface.toggle_folded(fold.id, !open);
        Some((fold.key, open))
    }

    /// Takes the tab's title and dot independently of the rows on screen.
    fn update_glance(&mut self, snap: &SessionSnap, slot_generation: u64) {
        // the slot counter can lag the snapshot it was read with
        self.glance_seen = self.glance_seen.max(slot_generation);
        if snap.generation < self.glance_generation {
            return;
        }
        self.glance_generation = snap.generation;
        self.glance_dot = snapshot_dot(snap);
        self.glance_untitled = snap.title.is_empty() && !settled(snap);
        if let Some(title) = snap.resolved_title() {
            if self.label != title {
                title.clone_into(&mut self.label);
            }
        } else {
            let id = short(&self.key.id);
            if self.label.strip_prefix("Session ") != Some(id) {
                self.label.clear();
                self.label.push_str("Session ");
                self.label.push_str(id);
            }
        }
    }

    /// The title of the tab, whole.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Releases the follow: the slot is no longer watched and the hub may
    /// keep the follow warm for a reopen.
    pub fn release(mut self, hub: &Hub) {
        self.set_watched(false);
        hub.close(&self.key);
        hub.retire(self.snap);
        if let Some(facts) = self.facts.take() {
            hub.retire(facts);
        }
    }
}

/// `list` without the folds of the groups among `ranges` that the records
/// kept from the other Compact setting (`stale`, which loses them), or
/// `None` when no row of those ranges is one.
fn drop_stale(
    list: &FeedList,
    stale: &mut FxHashSet<u64>,
    ranges: impl Iterator<Item = std::ops::Range<usize>>,
) -> Option<FeedList> {
    if stale.is_empty() {
        return None;
    }
    let mut folds = (**list.folds()).clone();
    let mut changed = false;
    for range in ranges {
        for at in range {
            if stale.is_empty() {
                break;
            }
            let Some(row) = list.rows().get(at) else {
                continue;
            };
            if matches!(&*row.body, RowBody::Group(_)) && stale.remove(&row.id.0) {
                changed |= folds.expanded.remove(&row.id.0);
                changed |= folds.collapsed.remove(&row.id.0);
            }
        }
    }
    changed.then(|| list.with_folds(folds))
}

/// A frame request that goes nowhere: a tab that is being opened is not
/// on screen yet.
struct NoFrame;

impl FrameRequest for NoFrame {
    fn request_frame(&mut self) {}
}

/// The follow has said all it will about the session's title: it is
/// live, or it will not come.
/// Whether the snapshot is of a session that is live and open: the
/// moment the old viewer opens the history of the turns.
fn opened_live(snap: &SessionSnap) -> bool {
    snap.status == Status::Live && !snap.closed
}

fn settled(snap: &SessionSnap) -> bool {
    !matches!(snap.status, Status::Connecting | Status::Replaying)
}

/// The first eight characters of an id.
pub fn short(id: &str) -> &str {
    let end = id.char_indices().nth(8).map_or(id.len(), |(at, _)| at);
    &id[..end]
}

/// Names a row for the layout dump: the kind of its body (the variant's
/// name) and the start of its text.
fn describe(row: &crate::feed::FeedRow) -> String {
    let debug = format!("{:?}", row.body());
    let kind: String = debug.chars().take_while(|c| c.is_alphanumeric()).collect();
    let text = super::copy::row_text(row.body()).replace('\n', " ");
    format!("{kind} {text}")
}
