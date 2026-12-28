//! One open session's feed: its follow, the last snapshot shown, the
//! surface over its rows, the folds, and the scroll anchor.
//!
//! **The reader's place.** The feed does not follow new output (see
//! `docs/desk.md`, "Reading position and live output"). When the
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

use ev_draw::color::Paint;
use ev_live::row::model::Role;
use ev_live::{Hub, RowBody, RowId, SessionKey, SessionSnap, Slot, Status};
use ev_ui::surface::{Anchor, Change, RowList, Surface};
use ev_ui::{Context, FrameRequest, Id, SurfaceView, Ui};
use rustc_hash::{FxHashMap, FxHashSet};

use super::model::{FeedList, Folds, Waits, convert, drawn, one};
use super::{copy, paint::FeedPrepare};
use crate::chrome::composer::Composer;
use crate::chrome::snapshot_dot;
use crate::pictures::Pictures;
use crate::theme::Styles;

mod agents;
mod catch_up;
pub(crate) use agents::AgentAuthority;
#[cfg(feature = "probe")]
pub use agents::agent_name_work_here;
mod cuts;
mod finding;
mod fold_focus;
mod pan;
mod pictures;
mod resize;
pub(crate) use crate::diagram::pose::Scene as PanScene;

pub use catch_up::CATCH_UP_ROWS;
#[cfg(feature = "probe")]
pub use catch_up::CatchGate;
pub(crate) use pictures::paints_theme;

/// What the records say of the session when it opens.
#[derive(Clone, Debug, Default)]
pub struct Restore {
    /// Where the feed was scrolled to: a row and the row's offset.
    pub anchor: Option<(u64, f32)>,
    /// The reader followed the end of the feed: it opens following it.
    pub follow: bool,
    /// The rows the reader opened although they default to closed.
    pub expanded: Vec<u64>,
    /// The rows the reader closed although they default to open.
    pub collapsed: Vec<u64>,
    /// The unsent message.
    pub draft: String,
    /// The draft reference exists but its text could not be read.
    pub draft_unavailable: bool,
    /// Compact was on when the folds were chosen.
    pub compact: bool,
    /// The bulk preference generation at the time of the save.
    pub group_fold_epoch: u64,
    /// Folds that have yet to be checked against the replayed row kind.
    pub pending_group_reset: FxHashSet<u64>,
    /// The images that were above the box.
    pub attachments: Vec<crate::record::workbench::SavedChip>,
    /// In-process only: reopening must not redirect a sourced draft.
    pub(crate) start_route: Option<ev_live::DirectoryRoute>,
    /// In-process only: the room beside the text of a small card.
    pub(crate) edge: Option<f32>,
}

/// Ignore streamed rows and counters. Only changes that affect what a
/// keystroke does should invalidate input between frames.
fn same_owner(a: &SessionSnap, b: &SessionSnap) -> bool {
    a.same_source(b) && a.controller == b.controller
}

fn same_turn(a: &SessionSnap, b: &SessionSnap) -> bool {
    a.open_turn == b.open_turn
        && a.running == b.running
        && a.human_shell_running == b.human_shell_running
}

fn same_shell_state(a: &SessionSnap, b: &SessionSnap) -> bool {
    a.closed == b.closed && a.running == b.running && a.pending.is_empty() == b.pending.is_empty()
}

fn same_plan(a: &SessionSnap, b: &SessionSnap) -> bool {
    a.facts.planning_pending == b.facts.planning_pending
        && a.facts.planning.as_ref().is_some_and(|plan| plan.enabled)
            == b.facts.planning.as_ref().is_some_and(|plan| plan.enabled)
}

fn same_goal(a: &SessionSnap, b: &SessionSnap) -> bool {
    fn key(snap: &SessionSnap) -> Option<(&str, &str, bool)> {
        snap.facts
            .goal
            .as_deref()
            .filter(|goal| goal.status != ev_protocol::GOAL_CLEARED)
            .map(|goal| {
                (
                    goal.id.as_str(),
                    goal.objective.as_str(),
                    matches!(
                        goal.status.as_str(),
                        ev_protocol::GOAL_COMPLETED | ev_protocol::GOAL_VERIFIED
                    ),
                )
            })
    }
    if a.facts
        .goal
        .as_ref()
        .zip(b.facts.goal.as_ref())
        .is_some_and(|(a, b)| Arc::ptr_eq(a, b))
    {
        return true;
    }
    key(a) == key(b)
}

#[derive(Clone, Copy)]
pub(crate) enum PresentedAction {
    Turn,
    DeclineQuestion,
    Goal,
    Send,
    Queue,
    Shell,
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
    /// Group IDs in the same rows as the presented surface.
    groups: FxHashSet<u64>,
    /// Only routes used by the rows currently shown.
    agents: agents::AgentRows,
    agents_dirty: bool,
    agent_authority: Option<std::sync::Weak<()>>,
    /// The session was seen live and open: its history was opened, as
    /// the old viewer opens it at the live frame, which a session that
    /// is closed already never gets.
    live_seen: bool,
    view: SurfaceView<FeedList, FeedPrepare>,
    pub(crate) presented_node: Option<Id>,
    /// First-work placeholder covered by this frame's composer rail.
    pub(crate) quiet_thinking: Option<RowId>,
    presented: Option<Arc<SessionSnap>>,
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
    /// How many rows there were and the last of them, and the first row of
    /// the reader's last message among them.
    exchange: (Option<(usize, u64)>, Option<u64>),
    /// The snapshot generation paired with the title and dot on screen.
    glance_generation: u64,
    /// Small, newest observed name authority even while the child tab
    /// only glances at its snapshots and retains old rows.
    loaded_agent: Option<LoadedAgentTitle>,
    /// The title the tab bar shows, whole: the bar cuts it to its room.
    label: String,
    /// The session is a machine's assistant, now or in an earlier chapter.
    pub(crate) assistant: bool,
    checked_chapter_turns: u32,
    pub(crate) recovered_assistant: bool,
    pub(crate) named_assistant_title: Option<Arc<str>>,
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
    code_headers: copy::CodeHeaders,
    /// The ready diagrams' poses and headers.
    poses: crate::diagram::pose::Poses,
    /// The reader sent a message and has not scrolled away since: the
    /// surface stays on its `Tail` anchor.
    following: bool,
    /// How high the window was at the last paint.
    window_height: f32,
    /// The window got another size with the end of the feed in it: the
    /// surface stays on its `Tail` anchor until the rows are laid out, or
    /// until a snapshot after this one arrives.
    holds_end: Option<u64>,
    /// The message under the pointer, which shows its controls.
    hovered: Option<Hovered>,
    action_stops: Vec<ActionStop>,
    keyboard_stops: bool,
    focused_stop: Option<Id>,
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
    /// The rows of the page the session was started on, until the
    /// session's own arrive.
    stand_in: Option<SurfaceView<FeedList, FeedPrepare>>,
    setup_actions: super::paint::note::SetupActions,
    /// When the line of a workspace being prepared last took its time.
    ticked: Option<ev_host::Time>,
    /// The session's newest snapshot while the one shown stands in for
    /// rows a worker builds (a warm open): its facts are the session's.
    facts: Option<Arc<SessionSnap>>,
    facts_seen: u64,
    pub(crate) seen_at: Option<i64>,
    pub(crate) find_area: Option<ev_draw::geom::Rect>,
    /// The fold heading the keyboard is on, if any.
    fold_focus: fold_focus::FoldFocus,
    /// A test's hold on the catch-up builds.
    #[cfg(feature = "probe")]
    gate: Option<catch_up::CatchGate>,
}

struct LoadedAgentTitle {
    parent: Arc<SessionKey>,
    title: String,
    route: ev_live::DirectoryRoute,
}

/// How often the line of a workspace being prepared takes the time.
pub(crate) const TICK: std::time::Duration = std::time::Duration::from_millis(250);
/// The line follows the first message: no further down than its rows.
const SETUP_WITHIN: usize = 64;

#[derive(Clone, Copy, PartialEq)]
struct ActionStop {
    index: usize,
    id: Id,
    rect: ev_draw::geom::Rect,
    label: &'static str,
}

/// A message the pointer is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hovered {
    /// The message's first row.
    pub head: u64,
    range: std::ops::Range<usize>,
    generation: u64,
    epoch: u64,
    voice_end: Option<u64>,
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
        compact: crate::record::Compact,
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
        let mut stale = restore.pending_group_reset.clone();
        if (restore.compact, restore.group_fold_epoch) != compact.stamp() {
            stale.extend(folds.expanded.iter().chain(&folds.collapsed).copied());
        }
        let live_seen = opened_live(&snap);
        let mut list = FeedList::new(snap.rows.clone(), Arc::new(folds))
            .with_compact(compact.on())
            .with_history_folded(!live_seen && snap.closed);
        list = drop_stale(&list, &mut stale, std::iter::once(0..list.rows().len())).unwrap_or(list);
        let prepare = Arc::new(FeedPrepare {
            document: false,
            styles,
            shapes: Arc::clone(&cx.shapes),
            pictures: Arc::clone(pictures),
            session: key.clone(),
            edge: restore.edge,
            rasters: Some(Arc::new(super::rasters::Rasters::new(Arc::clone(pictures)))),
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
        view.enable_selection(
            Paint::indexed(ev_edit::palette::slot::SELECTION),
            |row, previous, range, _, displayed, out| {
                crate::feed::paint::text::append_selected(
                    row, previous, range, displayed, false, out,
                )
            },
        );
        view.set_describe(describe);
        let mut tab = Self {
            key: key.clone(),
            glance_dot: 0,
            glance_untitled: false,
            glance_seen: 0,
            exchange: (None, None),
            glance_generation: 0,
            loaded_agent: None,
            slot,
            snap,
            seen: generation,
            groups: group_ids(list.rows().iter()).collect(),
            agents: agents::AgentRows::from_rows(list.rows().iter()),
            agents_dirty: true,
            agent_authority: None,
            list,
            live_seen,
            view,
            presented_node: None,
            quiet_thinking: None,
            presented: None,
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
            assistant: false,
            checked_chapter_turns: 0,
            recovered_assistant: false,
            named_assistant_title: None,
            stand_in: None,
            setup_actions: super::paint::note::SetupActions::default(),
            ticked: None,
            composer: Composer::restored(
                &restore.draft,
                &restore.attachments,
                restore.draft_unavailable,
            ),
            inline_open: std::collections::HashSet::new(),
            placing: restore.anchor.is_none(),
            place_reads: 0,
            reveal: None,
            end_below: false,
            poses: crate::diagram::pose::Poses::default(),
            code_headers: copy::CodeHeaders::default(),
            following: false,
            window_height: 0.0,
            holds_end: None,
            hovered: None,
            action_stops: Vec::new(),
            keyboard_stops: false,
            focused_stop: None,
            search: None,
            catch: None,
            inline_once: false,
            waited: None,
            facts: None,
            facts_seen: 0,
            seen_at: None,
            find_area: None,
            fold_focus: fold_focus::FoldFocus::default(),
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
        // a reader who followed the end follows it again: the intent is
        // kept, not inferred from where the view is
        if restore.follow && restore.anchor.is_none() {
            tab.follow_latest();
        }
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

    pub(crate) fn reconcile_restored(&mut self, hub: &Hub) {
        self.composer
            .attach
            .reconcile_restored(hub, &self.key, &self.slot);
    }

    /// ask once after a completed turn, including one replayed on restore.
    /// a quick turn can finish between two directory updates.
    pub(crate) fn check_chapter(&mut self) -> bool {
        let snap = self.snapshot();
        if snap.status != Status::Live
            || snap.closed
            || snap.running
            || !snap.pending.is_empty()
            || snap.totals.turns <= self.checked_chapter_turns
        {
            return false;
        }
        self.checked_chapter_turns = snap.totals.turns;
        true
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

    /// Dispatch may run before new rows paint, or while the feed is catching
    /// up. A fresh binding keeps delivery uncertainty local to this action.
    pub(crate) fn presented_binding(
        &self,
        hub: &Hub,
        action: PresentedAction,
    ) -> Option<ev_live::SubmitBinding> {
        let shown = self.presented.as_ref()?;
        let binding = hub.submit_binding(&self.key);
        let agrees = |snap: &SessionSnap| {
            same_owner(shown, snap)
                && match action {
                    PresentedAction::Turn => same_turn(shown, snap),
                    PresentedAction::DeclineQuestion => {
                        same_turn(shown, snap)
                            && shown.question.as_ref().map(|q| &q.id)
                                == snap.question.as_ref().map(|q| &q.id)
                    }
                    PresentedAction::Goal => same_goal(shown, snap),
                    PresentedAction::Send => same_turn(shown, snap) && same_plan(shown, snap),
                    PresentedAction::Queue => {
                        self.composer.queue_target(shown) == self.composer.queue_target(snap)
                    }
                    PresentedAction::Shell => {
                        same_plan(shown, snap) && same_shell_state(shown, snap)
                    }
                }
        };
        (binding.observed(shown) && agrees(self.facts()) && agrees(&self.slot.load()))
            .then_some(binding)
    }

    pub(crate) fn presented_goal(
        &self,
        hub: &Hub,
    ) -> Option<(ev_live::SubmitBinding, ev_protocol::command::ExpectGoal)> {
        let binding = self.presented_binding(hub, PresentedAction::Goal)?;
        let goal = self
            .presented
            .as_ref()?
            .facts
            .goal
            .as_deref()
            .filter(|goal| goal.status != ev_protocol::GOAL_CLEARED);
        let expect = goal.map_or(ev_protocol::command::ExpectGoal::Absent {}, Into::into);
        Some((binding, expect))
    }

    /// The generation of the snapshot shown.
    pub fn seen(&self) -> u64 {
        self.seen
    }

    /// The surface's view, to declare and paint.
    pub fn view(&mut self) -> &mut SurfaceView<FeedList, FeedPrepare> {
        &mut self.view
    }

    /// Observes the painted feed without changing the active pane.
    #[cfg(feature = "probe")]
    pub fn presentation(&self) -> &SurfaceView<FeedList, FeedPrepare> {
        &self.view
    }

    /// The exact snapshot that last supplied the painted input context.
    #[cfg(feature = "probe")]
    pub fn presented_snapshot(&self) -> Option<&Arc<SessionSnap>> {
        self.presented.as_ref()
    }

    /// Hits describe the last painted chunks, not a newly adopted replay.
    pub(crate) fn painted_source_matches(&self) -> bool {
        self.presented.as_ref().is_some_and(|shown| {
            shown.same_source(&self.snap)
                && shown.rows_epoch == self.snap.rows_epoch
                && shown.rows_epoch == shown.reset_epoch
                && shown.rows.ptr_eq(&self.snap.rows)
        })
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
        // the session is read again from the start: its first rows do not
        // hold the reader's, whose place waits as a saved one does
        if next.rows_epoch != self.snap.rows_epoch
            && !self.placing
            && let anchor @ Anchor::Row { .. } = self.anchor()
        {
            self.restore = Some(anchor);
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
        if let Some(folds) = opened_groups(&self.list, &list, &self.changes, &self.groups) {
            list = list.with_folds(folds);
        }
        let drawn: Vec<Change> = self
            .changes
            .iter()
            .filter_map(|change| drawn(change, &self.list, &list))
            .collect();
        self.sync_row_dependencies(&list);
        self.list = list;
        if !self.changes.is_empty() {
            self.view.surface_mut().set_rows(self.list.clone(), &drawn);
            let changes = std::mem::take(&mut self.changes);
            self.mirror(&changes);
            self.track_latest();
            let touched: Vec<_> = changes.iter().map(|c| c.new.clone()).collect();
            self.recut(&touched);
            self.changes = changes;
        }
        self.update_glance(&next, generation);
        self.search_stale(&next);
        if !self.raster_scope_matches(&next) {
            self.retire_rasters();
        }
        if next.status == Status::Live {
            self.composer.drop_settled(&next);
        }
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

    /// Updates the sparse dependencies for the rows being replaced.
    fn sync_row_dependencies(&mut self, list: &FeedList) {
        for change in &self.changes {
            for row in self.list.rows().range(change.old.clone()) {
                if matches!(&*row.body, RowBody::Group(_)) {
                    self.groups.remove(&row.id.0);
                }
                self.agents_dirty |= self.agents.remove(row);
            }
        }
        for change in &self.changes {
            for row in list.rows().range(change.new.clone()) {
                if matches!(&*row.body, RowBody::Group(_)) {
                    self.groups.insert(row.id.0);
                }
                self.agents_dirty |= self.agents.add(row);
            }
        }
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

    /// Whether the slot holds a snapshot neither the rows nor the facts
    /// were taken from.
    pub(crate) fn unseen(&self) -> bool {
        let generation = self.slot.generation();
        generation != self.facts_seen && generation != self.seen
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
                    || next.question.is_some() != shown.question.is_some()))
    }

    /// Puts the reader at the recorded anchor once its row exists, and
    /// holds them there while more of the history arrives; gives up when the session is live and the row never came (a reset, or a
    /// session that lost its history).
    fn settle_restore(&mut self, cx: &mut impl FrameRequest) {
        let Some(anchor @ Anchor::Row { id, .. }) = self.restore else {
            return;
        };
        if self.view.surface().row_top(id).is_some() {
            if settled(&self.snap) {
                self.restore = None;
            }
            self.view.scroll_to(cx, anchor);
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
    pub fn after_paint(&mut self, view: ev_draw::geom::Rect, scale: ev_draw::geom::Scale) -> bool {
        if let Some(old) = &self.presented {
            if !same_owner(old, &self.snap) || !same_plan(old, &self.snap) {
                self.composer.clear_presented_confirmation();
            } else {
                if !same_goal(old, &self.snap) {
                    self.composer.clear_goal_confirmation();
                }
                if !same_turn(old, &self.snap) {
                    self.composer.clear_turn_confirmation();
                }
                if !same_shell_state(old, &self.snap) {
                    self.composer.clear_shell_confirmation();
                }
            }
        }
        self.presented = Some(Arc::clone(&self.snap));
        let below = self
            .view
            .layout()
            .is_some_and(|l| l.scroll + view.h < l.content_height - 1.0);
        let changed = below != self.end_below;
        self.end_below = below;
        let unsettled = self.view.layout().is_some_and(|l| l.needs_frame);
        let surface = self.view.surface_mut();
        // a reader who scrolled up left the tail: the follow ends there
        self.following &= surface.anchor() == Anchor::Tail;
        self.holds_end = self
            .holds_end
            .filter(|&seen| seen == self.seen && surface.anchor() == Anchor::Tail && unsettled);
        if !self.following && self.holds_end.is_none() && surface.anchor() == Anchor::Tail {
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
        let headers_changed = self.code_headers.track(self.view.surface(), view);
        let pan_changed = self.track_diagram_headers(scale);
        let actions_changed = self.setup_actions.track(self.view.surface())
            | (self.keyboard_stops && self.track_action_stops());
        let layout_width = self.view.surface().shown_viewport().w;
        self.judge_answers(if layout_width > 0.0 {
            layout_width
        } else {
            view.w
        }) || changed
            || headers_changed
            || pan_changed
            || actions_changed
    }

    /// Declares code headers and returns the latest block copy request.
    pub(crate) fn copy_code_controls(
        &mut self,
        ui: &mut Ui,
        marks: &mut crate::icons::FloatMarks,
    ) -> Option<(usize, String)> {
        let rows = self.list.rows();
        let (order, at) = self.code_headers.declare(
            ui,
            marks,
            self.view.surface(),
            Id::new("feed"),
            |at, id| {
                rows.get(at)
                    .is_some_and(|row| row.id.0 == id && copy::code_head(&row.body))
            },
        )?;
        Some((order, copy::code_text(rows, at)?))
    }

    /// The scroll anchor, for the records: the recorded one while it
    /// waits for its row.
    pub fn anchor(&self) -> Anchor {
        self.restore.unwrap_or_else(|| self.view.surface().anchor())
    }

    /// Where the anchor puts the view in the content, within its ends:
    /// a scroll moves it at once, before the next layout.
    #[cfg(target_os = "macos")]
    pub(crate) fn scroll_position(&self) -> f64 {
        let surface = self.view.surface();
        let end = surface.content_extent() - f64::from(surface.shown_viewport().h);
        let at = match surface.anchor() {
            Anchor::Tail => end,
            Anchor::Row { id, offset } => surface
                .row_content_top(id)
                .map_or(0.0, |top| top - f64::from(offset)),
        };
        at.clamp(0.0, end.max(0.0))
    }

    /// How high the messages are, those not laid out yet as estimated.
    pub(crate) fn content_extent(&self) -> f64 {
        self.view.surface().content_extent()
    }

    /// No message in view is still as estimated.
    pub(crate) fn laid_out(&self) -> bool {
        self.view.layout().is_some_and(|l| l.placeholders == 0)
    }

    /// How high the last message of the reader and all after it are: all
    /// there is before the first. It looks for that message only when there
    /// are other rows than the last time.
    pub(crate) fn exchange_extent(&mut self) -> f64 {
        let rows = self.list.rows();
        let end = rows
            .get(rows.len().wrapping_sub(1))
            .map(|row| (rows.len(), row.id.0));
        if self.exchange.0 != end {
            let said = |at: usize| {
                let row = rows.get(at)?;
                let asked = match &*row.body {
                    RowBody::Text(block) => block.role == ev_live::row::model::Role::User,
                    RowBody::Note(note) => {
                        matches!(note.kind, ev_live::row::NoteKind::Automatic(_))
                    }
                    _ => false,
                };
                asked.then_some(row.id.0)
            };
            // back over what followed, then over the message's paragraphs
            let back = (0..rows.len()).rev().map(said).skip_while(Option::is_none);
            self.exchange = (end, back.map_while(|id| id).last());
        }
        let surface = self.view.surface();
        let top = self.exchange.1.and_then(|id| surface.row_content_top(id));
        surface.content_extent() - top.unwrap_or(0.0)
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
    /// happens for a row the feed does not have. Returns whether a fold opened.
    pub fn jump_to_row(&mut self, id: u64, cx: &mut impl FrameRequest) -> bool {
        self.restore = None;
        self.placing = false;
        // the folds that hide it open through the reader's folds, as
        // clicks would: the list stays what says what is open, so a
        // catch-up built meanwhile is dropped and one built later keeps
        // them open
        let before = self.folds();
        if let Some(index) = self.view.surface().row_index(id) {
            self.open_to(index);
        }
        self.view.reveal(cx, id);
        !Arc::ptr_eq(&before, self.list.folds())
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

    pub(crate) fn has_agent_names(&self) -> bool {
        !self.agents.is_empty()
    }

    /// The newest observed valid child facts, not a hidden tab's retained
    /// row snapshot. Retirement can occur independently of a new glance.
    pub(crate) fn loaded_agent_name(&self) -> Option<(&SessionKey, &str)> {
        let loaded = self.loaded_agent.as_ref()?;
        loaded
            .route
            .is_current()
            .then_some((&*loaded.parent, loaded.title.as_str()))
    }

    /// The reader's resolved-title object and presented row revision,
    /// for proving unrelated directory changes do not invalidate rows.
    #[cfg(feature = "probe")]
    pub fn agent_names_identity(&self) -> Option<usize> {
        self.list
            .agent_names
            .as_ref()
            .map(|names| Arc::as_ptr(names) as usize)
    }

    #[cfg(feature = "probe")]
    pub fn shown_row_revision(&self, id: u64) -> Option<u32> {
        use ev_ui::surface::{Row as _, RowList as _};
        let at = self.view.surface().row_index(id)?;
        self.list.get(at).map(|row| row.rev())
    }

    pub(crate) fn sync_agent_names(&mut self, authority: Option<&AgentAuthority>) {
        if self.agents.is_empty() {
            self.agents_dirty = false;
            self.agent_authority = None;
            if self.list.agent_names.take().is_some() {
                #[cfg(feature = "probe")]
                agents::count_work(2, 1);
                self.view.surface_mut().set_rows(self.list.clone(), &[]);
            }
            return;
        }
        let Some(authority) = authority else {
            return;
        };
        if !self.agents_dirty
            && self
                .agent_authority
                .as_ref()
                .is_some_and(|old| std::ptr::eq(old.as_ptr(), Arc::as_ptr(&authority.revision)))
        {
            return;
        }
        self.agents_dirty = false;
        self.agent_authority = Some(Arc::downgrade(&authority.revision));
        let Some((names, ids)) = self
            .agents
            .refresh(self.list.agent_names.as_deref(), authority)
        else {
            return;
        };
        self.list.agent_names = (!names.is_empty()).then(|| Arc::new(names));
        if !ids.is_empty() {
            self.list = self.list.with_bumped(&ids);
        }
        let surface = self.view.surface_mut();
        let mut regions: Vec<_> = ids
            .into_iter()
            .filter_map(|id| surface.row_index(id))
            .map(one)
            .collect();
        regions.sort_unstable_by_key(|region| region.new.start);
        surface.set_rows(self.list.clone(), &regions);
    }

    /// Whether the row at `index` is open (`None`: it does not fold).
    pub fn fold_open(&self, index: usize) -> Option<bool> {
        self.list.fold_at(index).map(|f| f.open)
    }

    /// The row at `index` of the snapshot the view shows.
    pub fn row(&self, index: usize) -> Option<ev_live::Row> {
        self.list.rows().get(index).cloned()
    }

    pub(crate) fn recorded_files(&self, index: usize) -> Option<Vec<ev_live::row::RecordedFile>> {
        ev_live::row::recorded_files(self.list.rows(), index)
    }

    /// Notes the row the pointer is over (`over`, an index of the
    /// snapshot shown), or that the pointer is on the message's controls
    /// (`hot`), which keeps the message hovered. Returns the message
    /// whose controls show.
    pub fn track_hover(&mut self, over: Option<usize>, hot: bool) -> Option<&Hovered> {
        if self.hovered.as_ref().is_some_and(|h| {
            h.generation == self.snap.generation
                && h.epoch == self.snap.rows_epoch
                && over.map_or(hot, |i| h.range.contains(&i))
        }) {
            return self.hovered.as_ref();
        }
        let message = over.and_then(|at| self.message(at));
        let found = message.as_ref().and_then(|(range, _)| {
            let head = self.list.rows().get(range.start)?.id.0;
            let last = self.list.rows().get(range.end - 1)?;
            let voice_end = matches!(&*last.body, RowBody::Text(block) if block.from_voice)
                .then_some(last.id.0);
            Some(Hovered {
                head,
                range: range.clone(),
                generation: self.snap.generation,
                epoch: self.snap.rows_epoch,
                voice_end,
            })
        });
        if found.is_some() {
            self.hovered = found;
        } else if over.is_some() || !hot {
            // on a row that is no message, or off the feed and the controls
            self.hovered = None;
        }
        if over.is_some() || !hot {
            self.point_at_end(over, message);
        }
        self.hovered.as_ref()
    }

    /// Shows the line of a turn's end while the pointer (`over`) is on it
    /// or on the answer above it. The row keeps its height either way.
    fn point_at_end(
        &mut self,
        over: Option<usize>,
        message: Option<(std::ops::Range<usize>, Role)>,
    ) {
        let end = over.and_then(|at| {
            let rows = self.list.rows();
            let end = |at| {
                let row = rows.get(at)?;
                matches!(&*row.body, RowBody::TurnEnd(_)).then_some(row.id.0)
            };
            end(at).or_else(|| match message? {
                (range, Role::Answer) => end(range.end),
                _ => None,
            })
        });
        let before = self.list.pointed();
        if before == end {
            return;
        }
        let surface = self.view.surface();
        let mut changes: Vec<_> = [before, end]
            .into_iter()
            .flatten()
            .filter_map(|id| surface.row_index(id))
            .map(one)
            .collect();
        changes.sort_unstable_by_key(|change| change.new.start);
        self.list = self.list.with_pointed(end);
        self.view
            .surface_mut()
            .set_rows(self.list.clone(), &changes);
    }

    /// The message whose controls were declared before updating hover.
    pub(crate) fn hovered_message(&self) -> Option<u64> {
        self.hovered.as_ref().map(|hovered| hovered.head)
    }

    /// One prepared representative per visible message, keyed by its opening
    /// row even when that row has scrolled out of view.
    fn track_action_stops(&mut self) -> bool {
        let mut count = 0;
        let mut changed = false;
        let surface = self.view.surface();
        for shown in surface.shown_rows() {
            let viewport = surface.shown_viewport();
            let mut rect = shown.rect.intersect(viewport);
            if shown.chunk.is_none() || rect.h <= 0.0 || rect.w <= 0.0 {
                continue;
            }
            let Some(row) = self
                .list
                .rows()
                .get(shown.index)
                .filter(|r| r.id.0 == shown.id)
            else {
                continue;
            };
            let mut action_index = shown.index;
            let (head, label) = match &*row.body {
                RowBody::Group(_) => {
                    let Some(at) = self.commentary_origin(shown.index) else {
                        continue;
                    };
                    let Some(head) = self.list.rows().get(at) else {
                        continue;
                    };
                    action_index = at;
                    (head, "Commentary actions")
                }
                RowBody::Text(b) => {
                    let Some((_, head)) = self.message_opening(shown.index, row, b) else {
                        continue;
                    };
                    let label = match b.role {
                        Role::User => "Message actions",
                        Role::Answer => "Answer actions",
                        Role::Note if matches!(&*head.body, RowBody::Text(b) if b.journal_seq.is_some()) => {
                            "Commentary actions"
                        }
                        _ => continue,
                    };
                    (head, label)
                }
                RowBody::Attachments(a) if a.opens && a.journal_seq.is_some() => {
                    (row, "Attachment actions")
                }
                _ => continue,
            };
            let id = Id::new("message-trigger")
                .with(head.id.0)
                .with(self.snap.rows_epoch);
            if count > 0 && self.action_stops[count - 1].id == id {
                continue;
            }
            // The first or last paragraph can be a sliver at the edge.
            rect.y = rect.y.min((viewport.y + viewport.h - 16.0).max(viewport.y));
            rect.h = 16.0;
            let stop = ActionStop {
                index: action_index,
                id,
                rect,
                label,
            };
            if let Some(old) = self.action_stops.get_mut(count) {
                changed |= *old != stop;
                *old = stop;
            } else {
                self.action_stops.push(stop);
                changed = true;
            }
            count += 1;
        }
        changed |= count != self.action_stops.len();
        self.action_stops.truncate(count);
        changed
    }

    /// The recorded message whose formatted paragraph appears in an open heading.
    pub(crate) fn commentary_origin(&self, index: usize) -> Option<usize> {
        let row = self.list.get(index)?;
        let block = row.commentary().filter(|_| row.open())?;
        block.journal_seq.map(|_| index + 1)
    }

    /// Projected message pieces are consecutive. Never borrow a journal
    /// sequence from a different role, depth, or synthetic group heading.
    pub(crate) fn message_opening(
        &self,
        index: usize,
        row: &ev_live::Row,
        block: &ev_live::row::model::TextBlock,
    ) -> Option<(usize, &ev_live::Row)> {
        let start = index.checked_sub(block.message_offset)?;
        let head = self.list.rows().get(start)?;
        (head.depth == row.depth
            && matches!(&*head.body, RowBody::Text(b) if b.opens && b.role == block.role))
        .then_some((start, head))
    }

    pub(crate) fn message_trigger(
        &mut self,
        ui: &mut ev_ui::Ui,
        styles: &Styles,
    ) -> Option<(usize, ev_draw::geom::Point, Id)> {
        // A pointer click can leave the feed focused. Its next Tab uses
        // the presented focus order, before that key changes modality.
        self.keyboard_stops =
            ui.focus_visible() || ui.focused() == Some(ui.scoped(Id::new("feed")));
        if !self.keyboard_stops {
            self.action_stops.clear();
            self.focused_stop = None;
            return None;
        }
        let previous = self.focused_stop.take();
        let mut pressed = None;
        for stop in &self.action_stops {
            let scoped = ui.scoped(stop.id);
            if ui.focused() == Some(scoped) {
                self.focused_stop = Some(scoped);
            }
            if let Some(back) =
                crate::chrome::message::trigger(ui, styles, stop.rect, stop.id, stop.label)
            {
                pressed = Some((
                    stop.index,
                    ev_draw::geom::Point::new(stop.rect.x + stop.rect.w - 18.0, stop.rect.y + 16.0),
                    back,
                ));
            }
        }
        if previous.is_some() && previous == ui.focused() && self.focused_stop.is_none() {
            ui.focus(Id::new("feed"));
        }
        pressed
    }

    /// Where the text goes on a feed this wide: its left edge and width.
    pub(crate) fn column(&self, width: f32) -> (f32, f32) {
        self.prepare.column(width)
    }

    /// The window rectangle of the first row of the message `hovered`
    /// names, as far as it is laid out.
    pub fn head_rect(&self, hovered: &Hovered) -> Option<ev_draw::geom::Rect> {
        self.view.surface().row_rect(hovered.head)
    }

    /// The window y where the message `hovered` names ends, when Live Voice
    /// handed it to the main thread.
    pub(crate) fn delegated_bottom(&self, hovered: &Hovered) -> Option<f32> {
        let rect = self.view.surface().row_rect(hovered.voice_end?)?;
        Some(rect.y + rect.h)
    }

    pub(crate) fn thinking_placeholder(&self, facts: &SessionSnap) -> Option<RowId> {
        let shown = self.snapshot();
        if shown.rows_epoch != shown.reset_epoch
            || shown.reset_epoch != facts.reset_epoch
            || shown.open_turn_entry.is_none()
            || shown.open_turn_entry != facts.open_turn_entry
        {
            return None;
        }
        // Live Voice captions can follow the journal's first-work row.
        let mut index = shown.rows.len();
        loop {
            index = index.checked_sub(1)?;
            let last = shown.rows.get(index)?;
            match &*last.body {
                RowBody::Text(block) if matches!(block.role, Role::Said | Role::Voice) => {}
                RowBody::Thinking(head) if head.placeholder => return Some(last.id),
                _ => return None,
            }
        }
    }

    pub(crate) fn set_waits(&mut self, waits: Waits) {
        let old = self.list.waits().targets();
        let next = waits.targets();
        // the cards of either state: only those rows paint again
        let cards: Vec<u64> = if Arc::ptr_eq(&self.list.waits().cards, &waits.cards) {
            Vec::new()
        } else {
            waits.cards.rows.clone()
        };
        let Some(list) = self.list.with_waits(waits) else {
            return;
        };
        let mut indices: Vec<_> = old
            .into_iter()
            .chain(next)
            .flatten()
            .map(|id| id.0)
            .chain(cards)
            .filter_map(|id| self.view.surface().row_index(id))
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

    /// Drop overrides for the groups whose default changes with Compact,
    /// including those still replaying. Commentary groups keep their folds.
    pub fn set_compact(&mut self, compact: bool) {
        let mut folds = (**self.list.folds()).clone();
        self.stale
            .extend(folds.expanded.iter().chain(&folds.collapsed).copied());
        let held = self.held_row_shown();
        let surface = self.view.surface();
        let top = surface.shown_viewport().y;
        let in_view: Vec<(u64, f32)> = match surface.anchor() {
            Anchor::Row { .. } => surface
                .shown_rows()
                .filter(|row| row.rect.y >= top)
                .map(|row| (row.id, row.rect.y - top))
                .collect(),
            Anchor::Tail => Vec::new(),
        };
        // known non-group overrides survive, and unresolved IDs are checked on replay.
        self.stale.retain(|id| surface.row_index(*id).is_none());
        let mut changes = Vec::with_capacity(self.groups.len());
        for id in &self.groups {
            if let Some(index) = surface.row_index(*id)
                && self.list.rows().get(index).is_some_and(compact_group)
            {
                folds.expanded.remove(id);
                folds.collapsed.remove(id);
                changes.push(one(index));
            }
        }
        changes.sort_unstable_by_key(|change| change.new.start);
        // a new folds Arc also invalidates a catch-up across two toggles to the same mode.
        self.list = self.list.with_compact(compact).with_folds(folds);
        if !changes.is_empty() {
            self.view
                .surface_mut()
                .set_rows(self.list.clone(), &changes);
            self.mirror(&changes);
            // the first row in view that is still shown stays where it was
            let surface = self.view.surface_mut();
            if let Some(&(id, offset)) = in_view
                .iter()
                .find(|(id, _)| surface.row_content_top(*id).is_some())
            {
                surface.scroll_to(Anchor::Row { id, offset });
            }
            if held {
                self.hold_shown_place();
            }
        }
    }

    /// What the reader chose to open or close.
    pub fn folds(&self) -> Arc<Folds> {
        Arc::clone(self.list.folds())
    }

    pub(crate) fn pending_group_reset(&self) -> &FxHashSet<u64> {
        &self.stale
    }

    /// Toggles the fold of the row at `index` when it can fold; returns
    /// the row's id and whether it is open now.
    pub fn toggle(&mut self, index: usize) -> Option<(u64, bool)> {
        let fold = self.list.fold_at(index)?;
        let held = self.held_row_shown();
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
        let read = surface.anchor();
        surface.toggle_folded(fold.id, !open);
        // closing hid the row that was read: the one that hid it shows
        if let (Anchor::Row { id: read, .. }, Anchor::Row { id, offset }) = (read, surface.anchor())
            && id != read
            && offset < 0.0
        {
            surface.scroll_to(Anchor::Row { id, offset: 0.0 });
        }
        if held {
            self.hold_shown_place();
        }
        Some((fold.key, open))
    }

    /// Whether the row of a place that is held is among those shown.
    fn held_row_shown(&self) -> bool {
        matches!(self.restore, Some(Anchor::Row { id, .. })
            if self.view.surface().row_top(id).is_some())
    }

    /// Holds the place shown now: a fold may have hidden the row held.
    fn hold_shown_place(&mut self) {
        self.restore = match self.view.surface().anchor() {
            place @ Anchor::Row { .. } => Some(place),
            Anchor::Tail => None,
        };
    }

    /// Takes the tab's title and dot independently of the rows on screen.
    fn update_glance(&mut self, snap: &SessionSnap, slot_generation: u64) {
        // the slot counter can lag the snapshot it was read with
        self.glance_seen = self.glance_seen.max(slot_generation);
        if snap.generation < self.glance_generation {
            return;
        }
        self.glance_generation = snap.generation;
        let name = (snap.id == self.key.id && snap.rows_epoch == snap.reset_epoch)
            .then(|| {
                let (_, route) = snap.transcript_owner()?;
                Some((snap.parent.as_ref()?, snap.resolved_title()?, route))
            })
            .flatten();
        if let Some((parent, title, route)) = name {
            let unchanged = self.loaded_agent.as_ref().is_some_and(|old| {
                old.parent == *parent && old.title == title && old.route == *route
            });
            if !unchanged {
                self.loaded_agent = Some(LoadedAgentTitle {
                    parent: Arc::clone(parent),
                    title: title.to_owned(),
                    route: route.clone(),
                });
            }
        } else {
            self.loaded_agent = None;
        }
        self.glance_dot = snapshot_dot(snap);
        self.glance_untitled = snap.title.is_empty() && !settled(snap);
        if let Some(title) = snap.resolved_title() {
            if self.label != title {
                title.clone_into(&mut self.label);
            }
        } else if self.stand_in.is_none() {
            let id = short(&self.key.id);
            if self.label.strip_prefix("Session ") != Some(id) {
                self.label.clear();
                self.label.push_str("Session ");
                self.label.push_str(id);
            }
        }
    }

    /// Shows `view`, the page the session was started on, under `title`
    /// until the session's own rows arrive.
    pub(crate) fn stand_in(
        &mut self,
        view: SurfaceView<FeedList, FeedPrepare>,
        title: Option<&str>,
    ) {
        if !self.arriving() {
            return;
        }
        if let Some(title) = title {
            title.clone_into(&mut self.label);
        }
        self.stand_in = Some(view);
    }

    /// The session's journal has not shown anything yet.
    fn arriving(&self) -> bool {
        self.snap.rows.is_empty()
            && matches!(self.snap.status, Status::Connecting | Status::Replaying)
    }

    /// The feed on screen: the session's, or what stands in for it.
    pub(crate) fn shown_view(&mut self) -> &mut SurfaceView<FeedList, FeedPrepare> {
        if self.stand_in.is_some() && !self.arriving() {
            self.stand_in = None;
        }
        self.stand_in.as_mut().unwrap_or(&mut self.view)
    }

    /// Paints what stands in for the feed, if anything does.
    pub(crate) fn paint_stand_in(&mut self, cx: &mut ev_ui::PaintCx) -> bool {
        let Some(view) = &mut self.stand_in else {
            return false;
        };
        crate::start::paint_opening(view, cx);
        // it says what the session does: an Enter acts on what is shown
        self.presented = Some(Arc::clone(&self.snap));
        true
    }

    /// The row of the line of the session's sources, when it says `state`.
    fn setup_in(&self, state: ev_live::row::SetupState) -> Option<usize> {
        self.list.rows().iter().take(SETUP_WITHIN).position(|row| {
            matches!(&*row.body, RowBody::Setup(line)
                if line.sources.is_some() && line.state == state)
        })
    }

    /// The session's sources are not its workspace yet.
    pub(crate) fn preparing(&self) -> bool {
        use ev_live::row::SetupState::{Failed, Pending};
        self.snap.totals.turns == 0
            && (self.setup_in(Pending).is_some() || self.setup_in(Failed).is_some())
    }

    /// What a line of sources that failed offers.
    pub(crate) fn setup_actions(
        &self,
        ui: &mut Ui,
        styles: &Styles,
    ) -> Option<super::paint::note::SetupAct> {
        if self.snap.totals.turns > 0 || self.snap.closed {
            return None;
        }
        self.setup_actions
            .declare(ui, styles, Id::new("feed"), true)
    }

    /// While the session's sources are prepared, has their line take the
    /// time again and asks for the frame after it.
    pub(crate) fn tick_setup(&mut self, ui: &mut Ui) {
        if self.snap.totals.turns > 0 || self.snap.closed {
            return;
        }
        let Some(at) = self.setup_in(ev_live::row::SetupState::Pending) else {
            return;
        };
        let now = ui.frame_time().now;
        if self.ticked.is_none_or(|last| now >= last + TICK) {
            self.ticked = Some(now);
            if let Some(row) = self.list.rows().get(at) {
                self.list = self.list.with_bumped(&[row.id.0]);
                self.view
                    .surface_mut()
                    .set_rows(self.list.clone(), &[one(at)]);
            }
        }
        ui.request_frame_at(now + TICK);
    }

    /// The title of the tab, whole.
    pub(crate) fn tab_label(&self) -> &str {
        self.named_assistant_title
            .as_deref()
            .unwrap_or_else(|| self.label())
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    /// Releases the follow: the slot is no longer watched and the hub may
    /// keep the follow warm for a reopen.
    pub fn release(mut self, hub: &Hub) {
        self.retire_rasters();
        self.set_watched(false);
        hub.close(&self.key);
        hub.retire(self.snap);
        if let Some(facts) = self.facts.take() {
            hub.retire(facts);
        }
    }
}

fn group_ids<'a>(rows: impl Iterator<Item = &'a ev_live::Row>) -> impl Iterator<Item = u64> {
    rows.filter_map(|row| matches!(&*row.body, RowBody::Group(_)).then_some(row.id.0))
}

fn compact_group(row: &ev_live::Row) -> bool {
    matches!(&*row.body, RowBody::Group(head) if head.compact_on != head.compact_off)
}

/// The folds of `list` with the generic groups open that formed around a row the
/// reader had opened in `old`, or `None` when no such group formed. A
/// closed group would take away what they are reading.
fn opened_groups(
    old: &FeedList,
    list: &FeedList,
    changes: &[Change],
    groups: &FxHashSet<u64>,
) -> Option<Folds> {
    let mut folds: Option<Folds> = None;
    let opened = &old.folds().expanded;
    if opened.is_empty() {
        return None;
    }
    let rows = list.rows();
    for change in changes {
        for (at, head) in change.new.clone().zip(rows.range(change.new.clone())) {
            if !compact_group(head) || groups.contains(&head.id.0) {
                continue;
            }
            let held = rows
                .range(at + 1..rows.len())
                .take_while(|row| row.depth > head.depth)
                .filter(|row| opened.contains(&row.id.0))
                .any(|row| old.rows().range(change.old.clone()).any(|r| r.id == row.id));
            if held && let Some(fold) = list.fold_at(at) {
                let now = folds.as_ref().unwrap_or(list.folds());
                folds = now.with(fold.key, fold.default, true).or(folds);
            }
        }
    }
    folds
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
            if stale.remove(&row.id.0) && compact_group(row) {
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
