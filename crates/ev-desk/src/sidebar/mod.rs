//! The sidebar: a surface over the directory's `shown` rows, which the
//! hub builds: every session on every machine in the directory's order
//! (attention first, then running, then recency), children nested under
//! their parents with a "View more" row past the third, and the search
//! and the machine and project menus applied on the hub's runtime
//! (`Hub::set_directory_filter`).
//!
//! The directory changes all the time, so each new snapshot reaches the
//! surface as `Tree::diff` changes: the surface is told only what moved.
//! The reader keeps their place by row id (the surface's anchor); a reader
//! at the very top stays at the top, so a session that needs attention
//! appears under their eyes instead of pushing them down.

mod model;
mod paint;
pub mod seen;

use std::fmt::Write;
use std::ops::Range;
use std::sync::{Arc, mpsc};

use ev_host::Waker;
use ev_live::{DirectorySnap, Hub, MachineStatus, SessionKey, SidebarBody, Slot};
use ev_ui::surface::{Change, RowList, Surface};
use ev_ui::{Context, Id, SurfaceView, Ui, ViewResponse};

pub use model::{Fold, Mark, More, SidebarList, SidebarRow, age, diff, row_id};
pub use paint::{FOLD, MORE_HEIGHT, PAD, PROJECT, ROW, STEP, SidebarPrepare, card_left, mark_word};
pub use seen::SeenIndex;
#[doc(hidden)]
pub use seen::copied as seen_copies;

use crate::theme::Styles;

type ProjectNames = Arc<[(Arc<str>, Arc<str>)]>;

/// How many rows around the view get a fresh age when the minute turns.
const RETIME_MARGIN: usize = 60;

/// The sidebar's view of the directory.
pub struct Sidebar {
    view: SurfaceView<SidebarList, SidebarPrepare>,
    list: SidebarList,
    snap: Arc<DirectorySnap>,
    seen: u64,
    held: HeldRefresh,
    changes: Vec<Change>,
    /// Some rows may still carry revisions from before an ambient update.
    deferred_revisions: bool,
    /// The row the keyboard is on, by index, while the list has the
    /// keyboard.
    cursor: Option<usize>,
    cursor_label: CursorLabel,
    /// Focus the list in the next frame.
    focus: bool,
    /// The machines that cannot be listed, with the error, for the rows
    /// that say so.
    lost: Vec<(Arc<str>, Arc<str>)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HeldKey {
    epoch: u64,
    generation: u64,
    range: Range<usize>,
}

// An obsolete answer must not own hidden membership: dropping its last
// reference on the UI thread would walk every hidden key.
struct HeldFacts {
    summary: Arc<ev_live::Summary>,
    project: Option<Arc<str>>,
    failed: u32,
}

type HeldRows = Vec<(usize, HeldFacts)>;

#[derive(Default)]
struct HeldRefresh {
    epoch: u64,
    done: Option<HeldKey>,
    pending: Option<(HeldKey, mpsc::Receiver<HeldRows>)>,
}

impl HeldRefresh {
    fn take(&mut self, wanted: Option<&HeldKey>) -> Option<HeldRows> {
        let (key, receiver) = self.pending.as_ref()?;
        match receiver.try_recv() {
            Ok(rows) => {
                let current = wanted == Some(key);
                let (key, _) = self.pending.take().unwrap();
                if current {
                    self.done = Some(key);
                    return Some(rows);
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => self.pending = None,
            Err(mpsc::TryRecvError::Empty) => {}
        }
        None
    }
}

#[derive(Default)]
struct CursorLabel {
    title: Option<Arc<str>>,
    failed: u32,
    text: String,
}

impl CursorLabel {
    fn get(&mut self, title: &Arc<str>, failed: u32) -> &str {
        if failed == 0 {
            return "";
        }
        if self.failed != failed || self.title.as_ref() != Some(title) {
            self.title = Some(Arc::clone(title));
            self.failed = failed;
            self.text.clear();
            let title = model::display_title(title);
            let child = if failed == 1 { "child" } else { "children" };
            let _ = write!(self.text, "{title}: {failed} {child} failed");
        }
        &self.text
    }
}

/// What the sidebar says when no row shows: `Looking for ev servers`
/// while no machine has answered, `No sessions yet` when the machines
/// list none, `No matching sessions` when the filters keep none.
pub fn empty_words(snap: &DirectorySnap) -> Option<&'static str> {
    if !snap.shown.is_empty() {
        return None;
    }
    Some(if snap.machines.is_empty() {
        "Looking for ev servers"
    } else if snap.total == 0 {
        "No sessions yet"
    } else {
        "No matching sessions"
    })
}

impl Sidebar {
    /// An empty sidebar whose ages are measured to `now_ms`.
    pub fn new(cx: &Context, styles: Styles, now_ms: i64) -> Self {
        let prepare = Arc::new(SidebarPrepare::new(styles, Arc::clone(&cx.shapes)));
        let snap = Arc::new(DirectorySnap::empty());
        let list = SidebarList::new(snap.shown.clone(), now_ms, false);
        let mut surface = Surface::new(prepare, &cx.pool);
        surface.set_rows(
            list.clone(),
            &[Change {
                old: 0..0,
                new: 0..0,
            }],
        );
        let mut view = SurfaceView::new(Id::new("sidebar-list"), surface);
        view.set_line_height(ROW);
        view.set_describe(describe);
        Self {
            view,
            list,
            snap,
            seen: 0,
            held: HeldRefresh::default(),
            changes: Vec::with_capacity(16),
            deferred_revisions: false,
            cursor: None,
            cursor_label: CursorLabel::default(),
            focus: false,
            lost: Vec::new(),
        }
    }

    /// The machines that cannot be listed, as `(name, error)`.
    pub fn lost(&self) -> &[(Arc<str>, Arc<str>)] {
        &self.lost
    }

    /// What to say when no row shows.
    pub fn empty_words(&self) -> Option<&'static str> {
        empty_words(&self.snap)
    }

    /// The surface's view, to declare and paint.
    pub fn view(&mut self) -> &mut SurfaceView<SidebarList, SidebarPrepare> {
        &mut self.view
    }

    /// Declares the list with the focused cursor's toolkit semantic label.
    pub(crate) fn declare(&mut self, ui: &mut Ui, focused: bool) -> ViewResponse {
        let label = if focused {
            self.cursor()
                .and_then(|at| self.list.rows().get(at))
                .and_then(|row| {
                    row.session()
                        .map(|summary| (&summary.title, row.hidden.failed))
                })
                .map_or("", |(title, failed)| self.cursor_label.get(title, failed))
        } else {
            ""
        };
        self.view.declare_labeled(ui, label)
    }

    /// The generation of the directory snapshot shown.
    pub fn seen(&self) -> u64 {
        self.seen
    }

    /// The snapshot shown.
    pub fn snapshot(&self) -> &Arc<DirectorySnap> {
        &self.snap
    }

    /// The session at `index`, for a click; none for a "View more" row.
    pub fn key_at(&self, index: usize) -> Option<SessionKey> {
        self.list.summary(index).map(|s| s.key.clone())
    }

    /// What a click on the row at `index` folds or unfolds, when the
    /// pointer is on the row's fold control: the session and whether it
    /// folds. The control is the row's own hit region; any other click
    /// opens the session.
    pub fn fold_at(&self, index: usize) -> Option<(SessionKey, bool)> {
        let hit = self.view.hover()?;
        (hit.index == index && hit.present && hit.hit == Some(paint::FOLD))
            .then(|| self.list.fold(index))
            .flatten()
    }

    /// What the "View more" row at `index` asks, for a click.
    pub fn more_at(&self, index: usize) -> Option<More> {
        self.list.more(index)
    }

    /// Shows `next`, which the slot published at `generation`, and hands
    /// the snapshot it replaces back to the hub.
    pub fn apply(&mut self, next: Arc<DirectorySnap>, generation: u64, hub: &Hub) {
        self.seen = generation;
        self.invalidate_hold();
        if Arc::ptr_eq(&next, &self.snap) {
            return;
        }
        let multi = next.machines.len() > 1;
        self.lost.clear();
        self.lost
            .extend(next.machines.iter().filter_map(|m| match &m.status {
                MachineStatus::Lost(why) => Some((Arc::clone(&m.name), Arc::clone(why))),
                MachineStatus::Connected => None,
            }));
        // keep the list of names while only the reasons change
        let names = self.lost.iter().map(|(name, _)| name);
        let offline = if names.clone().eq(self.list.offline().iter()) {
            Arc::clone(self.list.offline())
        } else {
            names.cloned().collect()
        };
        // ages move on their own clock (`retime`), not with snapshots
        let mut list = SidebarList::new(next.shown.clone(), self.list.now_ms(), multi)
            .with_marks(offline, Arc::clone(self.list.seen()))
            .with_searching(next.filter.opens_branches())
            .with_lit(self.list.lit());
        list.project_names = Arc::clone(&self.list.project_names);
        diff(&self.list, &list, &mut self.changes);
        let pinned = self.view.layout().is_none_or(|l| l.scroll <= 0.5);
        if !self.changes.is_empty() {
            self.view
                .surface_mut()
                .set_rows(list.clone(), &self.changes);
            if pinned {
                self.view.surface_mut().scroll_to_top();
            }
        }
        self.list = list;
        let old = std::mem::replace(&mut self.snap, next);
        hub.retire(old);
    }

    /// Relabels the current rows when the catalog changes on its own.
    pub(crate) fn set_project_names(&mut self, names: ProjectNames) {
        let old = &self.list.project_names;
        if old == &names {
            return;
        }
        let all = 0..self.list.len();
        let range = if self.deferred_revisions {
            all.clone()
        } else {
            single_project_rename(old, &names)
                .and_then(|project| project_rows(&self.list, project))
                .unwrap_or_else(|| all.clone())
        };
        if range == all {
            self.deferred_revisions = false;
        }
        self.list.project_names = names;
        self.view.surface_mut().set_rows(
            self.list.clone(),
            &[Change {
                old: range.clone(),
                new: range,
            }],
        );
    }

    /// The reader has seen more: the rows near the view paint again with
    /// the new marks.
    pub fn set_seen(&mut self, seen: Arc<SeenIndex>) {
        self.refresh_near_view(self.list.with_marks(Arc::clone(self.list.offline()), seen));
    }

    /// Puts the rows of `ids` on a card (the session on screen and the
    /// row the keyboard is on): those rows near the view paint again, the
    /// second line in the ink that reads on a card. Nothing happens while
    /// they are the same rows.
    pub fn set_lit(&mut self, ids: [Option<u64>; 2]) {
        let was = self.list.lit();
        if was == ids {
            return;
        }
        let list = self.list.with_lit(ids);
        self.deferred_revisions |= self.near_view().len() < self.list.len();
        self.changes.clear();
        for index in self.near_view() {
            let Some(row) = self.list.rows().get(index) else {
                continue;
            };
            let id = match &row.body {
                SidebarBody::Session { summary, .. } => model::row_id(&summary.key),
                SidebarBody::More { .. } => continue,
            };
            if was.contains(&Some(id)) != ids.contains(&Some(id)) {
                self.changes.push(Change {
                    old: index..index + 1,
                    new: index..index + 1,
                });
            }
        }
        if !self.changes.is_empty() {
            self.view
                .surface_mut()
                .set_rows(list.clone(), &self.changes);
        }
        self.list = list;
    }

    /// What the reader has seen, as the rows read it.
    pub fn seen_index(&self) -> &Arc<SeenIndex> {
        self.list.seen()
    }

    pub(crate) fn id_at(&self, index: usize) -> Option<u64> {
        self.list.id_at(index)
    }

    /// The row at `index`, as the painter sees it.
    pub fn row(&self, index: usize) -> Option<SidebarRow> {
        self.list.get(index)
    }

    /// Asks for keyboard focus in the next frame.
    pub fn focus(&mut self) {
        self.focus = true;
    }

    /// Takes the request for focus.
    pub fn take_focus(&mut self) -> bool {
        std::mem::take(&mut self.focus)
    }

    /// The row the keyboard is on.
    pub fn cursor(&self) -> Option<usize> {
        self.cursor.filter(|&at| at < self.list.len())
    }

    /// Puts the keyboard on the row at `index`, or on none.
    pub fn set_cursor(&mut self, index: Option<usize>) {
        self.cursor = index.filter(|&at| at < self.list.len());
    }

    /// Moves the keyboard up (`-1`) or down (`1`) by one row, starting at
    /// `from` when it is on none. Returns the row it is on.
    pub fn move_cursor(&mut self, by: isize, from: usize) -> Option<usize> {
        let len = self.list.len();
        if len == 0 {
            return None;
        }
        let at = self.cursor().unwrap_or(from.min(len - 1));
        let next = if self.cursor().is_none() {
            at
        } else {
            at.saturating_add_signed(by).min(len - 1)
        };
        self.cursor = Some(next);
        Some(next)
    }

    /// Moves the clock the ages are measured to. Only the rows near the
    /// view are painted again; the others keep the label they were
    /// painted with until they change or come back into reach.
    pub fn retime(&mut self, now_ms: i64) {
        if now_ms / 60_000 == self.list.now_ms() / 60_000 {
            return;
        }
        self.refresh_near_view(self.list.with_now_ms(now_ms));
    }

    fn refresh_near_view(&mut self, list: SidebarList) {
        let range = self.near_view();
        self.deferred_revisions |= range.len() < self.list.len();
        self.changes.clear();
        self.changes.push(Change {
            old: range.clone(),
            new: range,
        });
        self.view
            .surface_mut()
            .set_rows(list.clone(), &self.changes);
        self.list = list;
    }

    /// The rows around the view, which a held list keeps current.
    fn near_view(&self) -> std::ops::Range<usize> {
        let len = self.list.len();
        let view = self
            .view
            .layout()
            .map_or(0..len.min(2 * RETIME_MARGIN), |l| l.rows_in_view.clone());
        view.start.saturating_sub(RETIME_MARGIN)..(view.end + RETIME_MARGIN).min(len)
    }

    /// Invalidates answers for the previous hold or row projection without
    /// freeing the worker slot until the outstanding job actually returns.
    pub(crate) fn invalidate_hold(&mut self) {
        self.held.epoch += 1;
        self.held.done = None;
    }

    pub(crate) fn held_seen(&self) -> u64 {
        self.held.done.as_ref().map_or(0, |key| key.generation)
    }

    fn held_key(&self, generation: u64) -> Option<HeldKey> {
        let layout = self.view.layout()?;
        (!layout.rows_in_view.is_empty()).then(|| HeldKey {
            epoch: self.held.epoch,
            generation,
            range: self.near_view(),
        })
    }

    pub(crate) fn request_held(
        &mut self,
        generation: u64,
        directory: &Slot<DirectorySnap>,
        hub: &Hub,
        waker: &Waker,
    ) {
        if self.held.pending.is_some() {
            // when it returns, read the latest generation and layout again
            return;
        }
        let Some(key) = self.held_key(generation) else {
            return;
        };
        if self.held.done.as_ref() == Some(&key) {
            return;
        }
        let rows = self.list.rows().clone();
        // `generation` was read before this load, so another publication
        // can only make the snapshot newer and prompt a follow-up pass.
        let next = directory.load();
        let range = key.range.clone();
        let (send, receive) = mpsc::sync_channel(1);
        let waker = waker.clone();
        self.held.pending = Some((key, receive));
        hub.compute(
            move || {
                range
                    .filter_map(|index| Some((index, fresher(rows.get(index)?, &next)?)))
                    .collect()
            },
            move |result| {
                if send.send(result).is_ok() {
                    waker.wake();
                }
            },
        );
    }

    /// Applies only changed row facts, not a new projection. In particular,
    /// the worker cannot change the cursor, focus, anchor or membership.
    pub(crate) fn take_held(&mut self, generation: Option<u64>) -> bool {
        let wanted = generation.and_then(|generation| self.held_key(generation));
        let Some(updated) = self.held.take(wanted.as_ref()) else {
            return false;
        };
        if updated.is_empty() {
            return false;
        }
        let mut rows = self.list.rows().clone();
        self.changes.clear();
        for (index, facts) in updated {
            let mut row = rows.get(index).expect("matching held projection").clone();
            let SidebarBody::Session { summary, .. } = &mut row.body else {
                unreachable!("held facts only update session rows");
            };
            *summary = facts.summary;
            row.project = facts.project;
            row.hidden.failed = facts.failed;
            rows.set(index, row);
            self.changes.push(Change {
                old: index..index + 1,
                new: index..index + 1,
            });
        }
        let list = self.list.with_rows(rows);
        self.view
            .surface_mut()
            .set_rows(list.clone(), &self.changes);
        self.list = list;
        true
    }

    /// The rows of the surface, for tests and counters.
    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// Whether the directory is empty.
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }
}

/// Refreshes facts for a held row without changing its membership or place.
/// Walking its hidden members belongs on the worker, not on the UI thread.
/// A single label changed; additions, removals and bulk edits use the full update.
fn single_project_rename<'a>(old: &'a ProjectNames, new: &ProjectNames) -> Option<&'a str> {
    if old.len() != new.len() {
        return None;
    }
    let mut renamed = None;
    for ((id, before), (new_id, after)) in old.iter().zip(new.iter()) {
        if id != new_id {
            return None;
        }
        if before != after {
            if renamed.is_some() {
                return None;
            }
            renamed = Some(id.as_ref());
        }
    }
    renamed
}

fn project_rows(list: &SidebarList, project: &str) -> Option<Range<usize>> {
    // use a single range to keep the in-place update from reclaiming row IDs
    const MAX_SPAN: usize = 64;
    let mut affected: Option<Range<usize>> = None;
    for (at, row) in list.rows().iter().enumerate() {
        if row.project.as_deref() == Some(project) {
            let span = affected.get_or_insert(at..at + 1);
            span.end = at + 1;
            if span.len() > MAX_SPAN {
                return None;
            }
        }
    }
    Some(affected.unwrap_or(0..0))
}

fn fresher(row: &ev_live::SidebarRow, next: &DirectorySnap) -> Option<HeldFacts> {
    let SidebarBody::Session { summary, .. } = &row.body else {
        return None;
    };
    let newer = next.session(&summary.key)?;
    // the held row can outlive a change to its branch root's project.
    let mut root = newer;
    for _ in 0..newer.depth {
        let Some(parent) = root.parent.as_ref().and_then(|key| next.session(key)) else {
            break;
        };
        root = parent;
    }
    let failed = row.hidden_failures_in(next);
    if (Arc::ptr_eq(newer, summary) || **newer == **summary)
        && root.project == row.project
        && failed == row.hidden.failed
    {
        return None;
    }
    Some(HeldFacts {
        summary: Arc::clone(newer),
        project: root.project.clone(),
        failed,
    })
}

/// Names a row for the layout dump: a session by its title, a "View
/// more" row by its parent's.
fn describe(row: &SidebarRow) -> String {
    match &row.more {
        Some(_) => format!("view-more {}", row.summary.title),
        None => format!("session {}", row.summary.title),
    }
}

#[cfg(test)]
mod tests {
    use super::{CursorLabel, HeldKey, HeldRefresh};
    use ev_gauge::alloc::{installed, thread_counts};
    use std::hint::black_box;
    use std::sync::mpsc;

    #[test]
    fn a_late_held_answer_cannot_overwrite_the_current_request() {
        let wanted = HeldKey {
            epoch: 2,
            generation: 5,
            range: 100..120,
        };
        let mut held = HeldRefresh::default();
        for stale in [
            HeldKey {
                epoch: 1,
                ..wanted.clone()
            },
            HeldKey {
                generation: 4,
                ..wanted.clone()
            },
            HeldKey {
                range: 0..20,
                ..wanted.clone()
            },
            wanted.clone(),
        ] {
            let (send, receive) = mpsc::sync_channel(1);
            held.pending = Some((stale, receive));
            assert!(held.take(Some(&wanted)).is_none());
            assert!(
                held.pending.is_some(),
                "keep the slot while work is in flight"
            );
            send.send(Vec::new()).unwrap();
            let current = held.pending.as_ref().unwrap().0 == wanted;
            assert_eq!(held.take(Some(&wanted)).is_some(), current);
            assert!(
                held.pending.is_none(),
                "release the slot even for stale work"
            );
            assert_eq!(held.done.as_ref(), current.then_some(&wanted));
        }
    }

    #[test]
    fn a_warm_plural_cursor_label_does_not_allocate() {
        assert!(installed());
        let mut label = CursorLabel::default();
        let title = "".into();
        assert_eq!(label.get(&title, 2), "No input yet: 2 children failed");
        let before = thread_counts().0;
        for _ in 0..64 {
            black_box(label.get(black_box(&title), black_box(2)));
        }
        assert_eq!(thread_counts().0 - before, 0);
        let title = "New title".into();
        assert_eq!(label.get(&title, 2), "New title: 2 children failed");
        assert_eq!(label.get(&title, 1), "New title: 1 child failed");
        assert_eq!(label.get(&title, 0), "");
    }
}
