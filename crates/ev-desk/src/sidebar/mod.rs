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

use std::sync::Arc;

use ev_live::{DirectorySnap, Hub, MachineStatus, SessionKey, SidebarBody};
use ev_ui::surface::{Change, RowList, Surface};
use ev_ui::{Context, Id, SurfaceView};

pub use model::{Fold, Mark, More, SidebarList, SidebarRow, age, diff, row_id};
pub use paint::{FOLD, MORE_HEIGHT, PAD, PROJECT, ROW, STEP, SidebarPrepare, card_left, mark_word};
pub use seen::SeenIndex;
#[doc(hidden)]
pub use seen::copied as seen_copies;

use crate::theme::Styles;

/// How many rows around the view get a fresh age when the minute turns.
const RETIME_MARGIN: usize = 60;

/// The sidebar's view of the directory.
pub struct Sidebar {
    view: SurfaceView<SidebarList, SidebarPrepare>,
    list: SidebarList,
    snap: Arc<DirectorySnap>,
    seen: u64,
    changes: Vec<Change>,
    /// The row the keyboard is on, by index, while the list has the
    /// keyboard.
    cursor: Option<usize>,
    /// Focus the list in the next frame.
    focus: bool,
    /// The machines that cannot be listed, with the error, for the rows
    /// that say so.
    lost: Vec<(Arc<str>, Arc<str>)>,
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
            changes: Vec::with_capacity(16),
            cursor: None,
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
        if Arc::ptr_eq(&next, &self.snap) {
            return;
        }
        let multi = next.machines.len() > 1;
        // the machines out of reach: the same list while they are the same
        let unreachable: Vec<Arc<str>> = next
            .machines
            .iter()
            .filter(|m| matches!(m.status, MachineStatus::Lost(_)))
            .map(|m| Arc::clone(&m.name))
            .collect();
        self.lost.clear();
        self.lost
            .extend(next.machines.iter().filter_map(|m| match &m.status {
                MachineStatus::Lost(why) => Some((Arc::clone(&m.name), Arc::clone(why))),
                MachineStatus::Connected => None,
            }));
        let offline = if unreachable[..] == self.list.offline()[..] {
            Arc::clone(self.list.offline())
        } else {
            Arc::from(unreachable)
        };
        // ages move on their own clock (`retime`), not with snapshots
        let searching = !next.filter.query.trim().is_empty()
            || next.filter.project != ev_live::ProjectFilter::Any;
        let list = SidebarList::new(next.shown.clone(), self.list.now_ms(), multi)
            .with_marks(offline, Arc::clone(self.list.seen()))
            .with_searching(searching)
            .with_lit(self.list.lit());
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

    /// The reader has seen more: the rows near the view paint again with
    /// the new marks.
    pub fn set_seen(&mut self, seen: Arc<SeenIndex>) {
        let len = self.list.len();
        let view = self
            .view
            .layout()
            .map_or(0..len.min(2 * RETIME_MARGIN), |l| l.rows_in_view.clone());
        let range = view.start.saturating_sub(RETIME_MARGIN)..(view.end + RETIME_MARGIN).min(len);
        let list = self.list.with_marks(Arc::clone(self.list.offline()), seen);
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
        let len = self.list.len();
        let view = self
            .view
            .layout()
            .map_or(0..len.min(2 * RETIME_MARGIN), |l| l.rows_in_view.clone());
        let range = view.start.saturating_sub(RETIME_MARGIN)..(view.end + RETIME_MARGIN).min(len);
        let list = SidebarList::new(self.list.rows().clone(), now_ms, self.list.multi())
            .with_marks(
                Arc::clone(self.list.offline()),
                Arc::clone(self.list.seen()),
            )
            .with_searching(self.list.searching())
            .with_lit(self.list.lit());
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

    /// The row at `index` with the session's facts from `next`, when
    /// `next` has newer ones. Only the facts of the row change: its
    /// place, its depth and what its branch hides are as shown.
    fn fresher(&self, index: usize, next: &DirectorySnap) -> Option<ev_live::SidebarRow> {
        let row = self.list.rows().get(index)?;
        let SidebarBody::Session { summary, .. } = &row.body else {
            return None;
        };
        let newer = next.session(&summary.key)?;
        if Arc::ptr_eq(newer, summary) || **newer == **summary {
            return None;
        }
        let mut row = row.clone();
        if let SidebarBody::Session { summary, .. } = &mut row.body {
            *summary = Arc::clone(newer);
        }
        Some(row)
    }

    /// While the order is held: whether a row near the view has newer
    /// facts in `next`. A new or gone session is not a difference here:
    /// it waits for the hold to end.
    pub fn held_differs(&self, next: &DirectorySnap) -> bool {
        self.near_view()
            .any(|index| self.fresher(index, next).is_some())
    }

    /// While the order is held: takes the facts of `next` for the rows
    /// near the view, each in its place. The snapshot shown stays the
    /// one the hold began with, so the rest, and the order, apply when it
    /// ends. The work is bounded by the rows near the view.
    pub fn hold_apply(&mut self, next: &DirectorySnap) {
        let mut rows = self.list.rows().clone();
        self.changes.clear();
        for index in self.near_view() {
            if let Some(row) = self.fresher(index, next) {
                rows.set(index, row);
                self.changes.push(Change {
                    old: index..index + 1,
                    new: index..index + 1,
                });
            }
        }
        if self.changes.is_empty() {
            return;
        }
        let list = self.list.with_rows(rows);
        self.view
            .surface_mut()
            .set_rows(list.clone(), &self.changes);
        self.list = list;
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

/// Names a row for the layout dump: a session by its title, a "View
/// more" row by its parent's.
fn describe(row: &SidebarRow) -> String {
    match &row.more {
        Some(_) => format!("view-more {}", row.summary.title),
        None => format!("session {}", row.summary.title),
    }
}
