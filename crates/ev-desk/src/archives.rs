//! The Archives page: the library of archived sessions, as the old
//! viewer draws it (`144c5067:crates/ev-view/src/archives.rs`).
//!
//! The list is a surface over the data plane's `ArchiveSnap`: the hub
//! filters by the search and sorts on its runtime (`Hub::set_archives`),
//! names the one region each new snapshot changed, and the UI thread
//! reads only the rows in view. The checkbox of a row is drawn over the
//! row's chunk in the frame's own layer, so checking a record, or all of
//! ten thousand, prepares nothing again. While the page is closed there
//! is no `Library`, and the hub's task for it waits and holds nothing.
//!
//! Checked records are a set of keys: Select all takes the keys of the
//! snapshot it was pressed on, so a record that arrives later is never
//! checked by it, and a snapshot that drops a record drops its check.
//! A search clears the checks: only what is shown may be deleted in bulk.

use std::sync::Arc;

use ev_draw::color::Paint;
use ev_draw::geom::{Point, Rect, Size};
use ev_draw::instance::Instance;
use ev_draw::text::{ShapeCache, TextStyle};
use ev_live::{ArchiveRecord, ArchiveSnap, ArchiveState, DeletePlan, Hub, SessionKey};
use ev_ui::surface::{Change, Prepare, PrepareCx, Prepared, Row, RowList, Surface};
use ev_ui::{Context, Id, LINK, SurfaceView, TextFieldState};
use rustc_hash::FxHashSet;

use crate::sidebar::row_id;
use crate::text::{clip, put, run};
use crate::theme::{Styles, Type, height, icon, radius, role, side, space};

/// The hit id of a row's checkbox, apart from the row's own.
pub const CHECK: u64 = LINK | 1;
/// The checkbox's side and how far in from the row's left edge it sits:
/// on the list's text edge, the sidebar's (a row's card hangs one chrome
/// bleed outside it).
pub const BOX: f32 = icon::ROW;
pub const BOX_LEFT: f32 = side::TEXT;
/// How far in from the row's edge the text starts (after the 16-point
/// box and its 8) and ends.
const TEXT_LEFT: f32 = BOX_LEFT + BOX + space::S8;
const TEXT_RIGHT: f32 = side::TEXT;
/// The sidebar's row: 8, a `ui` line, a `caption` line, 8.
const TOP: f32 = space::S8;

/// Which records are checked for a bulk action: the keys the reader
/// checked, and for Select all the keys of the snapshot it was pressed
/// on. Records that arrive later are not in it, and a record that
/// leaves the listing is dropped (`Library::apply`).
#[derive(Clone, Debug, Default)]
pub struct Checked {
    set: FxHashSet<SessionKey>,
}

impl Checked {
    pub fn contains(&self, key: &SessionKey) -> bool {
        self.set.contains(key)
    }

    /// Whether a record with this id is checked, on any machine.
    pub fn contains_id(&self, id: &str) -> bool {
        self.set.iter().any(|key| &*key.id == id)
    }

    /// How many records are checked.
    pub fn count(&self) -> usize {
        self.set.len()
    }

    pub fn toggle(&mut self, key: &SessionKey) {
        if !self.set.remove(key) {
            self.set.insert(key.clone());
        }
    }

    /// Checks `key` whatever it was.
    pub fn check(&mut self, key: &SessionKey) {
        self.set.insert(key.clone());
    }

    /// Checks every record of `rows`.
    pub fn all(&mut self, rows: &[ArchiveRecord]) {
        self.set.extend(rows.iter().map(|r| r.summary.key.clone()));
    }

    pub fn clear(&mut self) {
        self.set.clear();
    }

    /// Keeps the records `snap` lists.
    pub fn retain(&mut self, snap: &ArchiveSnap) {
        if !self.set.is_empty() {
            self.set.retain(|key| snap.position(key).is_some());
        }
    }

    /// What a deletion of the checked records is asked as.
    pub fn selection(&self) -> ev_live::Selection {
        ev_live::Selection::Keys(self.set.iter().cloned().collect())
    }
}

/// One row of the list.
#[derive(Clone)]
pub struct ArchiveRow {
    pub record: ArchiveRecord,
    /// Rows name their machine: records of several machines show.
    pub machines: bool,
    id: u64,
    rev: u32,
}

impl Row for ArchiveRow {
    fn id(&self) -> u64 {
        self.id
    }

    fn rev(&self) -> u32 {
        self.rev
    }

    fn depth(&self) -> u8 {
        0
    }
}

/// The snapshot's rows for a surface.
#[derive(Clone)]
pub struct ArchiveList {
    rows: Arc<[ArchiveRecord]>,
    machines: bool,
}

impl ArchiveList {
    fn new(snap: &ArchiveSnap) -> Self {
        Self {
            rows: Arc::clone(&snap.rows),
            machines: snap.machines,
        }
    }
}

impl RowList for ArchiveList {
    type Row = ArchiveRow;

    fn len(&self) -> usize {
        self.rows.len()
    }

    fn get(&self, index: usize) -> Option<ArchiveRow> {
        let record = self.rows.get(index)?;
        let summary = &record.summary;
        let bits = summary.updated_ms.cast_unsigned();
        let mut rev =
            u32::try_from(bits & 0xffff_ffff).unwrap_or(0) ^ u32::try_from(bits >> 32).unwrap_or(0);
        rev = rev.rotate_left(3) ^ record.state() as u32 ^ (u32::from(self.machines) << 4);
        rev ^= u32::from(record.offline) << 5;
        // a title change is a change of the row
        for byte in summary.title.bytes().take(64) {
            rev = rev.rotate_left(5) ^ u32::from(byte);
        }
        Some(ArchiveRow {
            id: row_id(&summary.key),
            rev,
            machines: self.machines,
            record: record.clone(),
        })
    }
}

/// How a row of the list looks.
pub struct ArchivePrepare {
    pub styles: Styles,
    pub shapes: Arc<ShapeCache>,
}

/// What the row's second line says: the date, the machine when several
/// show, and the state.
pub fn meta(row: &ArchiveRow, out: &mut String) {
    use std::fmt::Write as _;
    out.clear();
    let date = chrono::DateTime::from_timestamp_millis(row.record.summary.updated_ms)
        .unwrap_or_default()
        .with_timezone(&chrono::Local);
    let _ = write!(out, "{}", date.format("%b %-d"));
    out.push_str(" \u{b7} ");
    if row.machines {
        out.push_str(&row.record.summary.key.machine);
        out.push_str(" \u{b7} ");
    }
    out.push_str(row.record.state().label());
}

/// Where the row the reader clicked sits in `rows` now: a click carries
/// the index and the id the row had in the snapshot on screen, and a
/// newer snapshot may have moved it. The index is tried first, so the
/// scan that finds a moved row runs only after a change.
pub fn locate(rows: &[ArchiveRecord], index: usize, id: u64) -> Option<usize> {
    if rows
        .get(index)
        .is_some_and(|r| row_id(&r.summary.key) == id)
    {
        return Some(index);
    }
    rows.iter().position(|r| row_id(&r.summary.key) == id)
}

/// The words of a record's title: the session's, or `Untitled session`.
pub fn title_of(record: &ArchiveRecord) -> &str {
    let title = record.summary.title.trim();
    if title.is_empty() {
        "Untitled session"
    } else {
        title
    }
}

impl Prepare for ArchivePrepare {
    type Row = ArchiveRow;

    fn estimate(&self, _: &ArchiveRow, _: f32) -> f32 {
        height::SESSION_ROW
    }

    fn prepare(&self, row: &ArchiveRow, cx: &mut PrepareCx<'_>) -> Prepared {
        let styles = &self.styles;
        let width = cx.width;
        cx.builder
            .hit(Rect::new(0.0, 0.0, width, height::SESSION_ROW), LINK);
        // the checkbox's own hit, over the row's
        let top = (height::SESSION_ROW - BOX) / 2.0;
        cx.builder.hit(
            Rect::new(
                BOX_LEFT - space::S4,
                top - space::S4,
                BOX + space::S8,
                BOX + space::S8,
            ),
            CHECK,
        );
        cx.builder.back(
            Instance::quad(
                Rect::new(BOX_LEFT, top, BOX, BOX),
                Paint::Indexed {
                    index: ev_draw::color::PaletteIndex(role::BG),
                    alpha: 0,
                },
            )
            .radius(radius::SMALL)
            .border(1.0, Paint::indexed(role::TEXT_3)),
        );
        let room = (width - TEXT_LEFT - TEXT_RIGHT).max(20.0);
        let offline = row.record.offline;
        let dim = |style: TextStyle| match style.paint {
            Paint::Indexed { index, .. } if offline => TextStyle {
                paint: Paint::Indexed { index, alpha: 140 },
                ..style
            },
            _ => style,
        };
        let title = title_of(&row.record);
        let title_style = dim(styles.ui);
        let shown = clip(&self.shapes, cx.shaper, title, title_style, room);
        put(
            cx,
            &self.shapes,
            (&shown, &[run(&shown, title_style)]),
            Point::new(TEXT_LEFT, TOP),
            None,
        );
        let mut line = String::with_capacity(48);
        meta(row, &mut line);
        // the date and the state show nowhere else for a row that is not
        // selected: the second ink, which also reads on the card. Cleanup
        // pending waits for the reader: amber
        let pending = row.record.state() == ArchiveState::CleanupPending;
        let meta_style = dim(TextStyle {
            paint: Paint::indexed(if pending { role::ACCENT } else { role::TEXT_2 }),
            ..styles.row_meta
        });
        let shown = clip(&self.shapes, cx.shaper, &line, meta_style, room);
        put(
            cx,
            &self.shapes,
            (&shown, &[run(&shown, meta_style)]),
            Point::new(TEXT_LEFT, TOP + Type::UI.line),
            None,
        );
        let chunk = cx
            .builder
            .finish(Size::new(width, height::SESSION_ROW), cx.arena);
        Prepared {
            height: height::SESSION_ROW,
            chunk,
        }
    }
}

/// Where a deletion stands.
pub enum Stage {
    /// The data plane works out what would go.
    Planning,
    /// The dialog asks, with what it would remove.
    Asking {
        plan: Arc<DeletePlan>,
        /// A file tab of one of the sessions holds unsaved text.
        drafts: bool,
    },
    /// The deletions run.
    Running(Arc<DeletePlan>),
}

/// A deletion that was confirmed and runs. The window keeps it, not the
/// page: the report of the data plane reaches the window whether the
/// page is still open or not.
pub struct Running {
    pub ticket: u64,
    pub plan: Arc<DeletePlan>,
    /// The targets whose tab held an unsent message when the reader
    /// confirmed: the dialog said it would go. Text typed after is not
    /// covered by that.
    pub warned: Vec<SessionKey>,
}

/// A deletion the reader asked for, and the ticket its answers carry.
pub struct Deletion {
    pub ticket: u64,
    /// The session a deletion of one names, as the reader's last check:
    /// its title and its machine. Empty for several.
    pub name: String,
    /// What the running dialog says: how far the deletions are.
    pub progress: String,
    pub stage: Stage,
}

/// What the page says besides its records: how a deletion or an
/// archive ended.
pub struct Banner {
    pub title: String,
    pub detail: String,
    pub failed: bool,
}

/// The texts the page builds from the snapshot, once per change.
#[derive(Default)]
pub struct Texts {
    /// `N records` or `N selected`, and what it was built for.
    pub count: String,
    pub counted: Option<(usize, usize, u32)>,
    /// The row of the selected record's details.
    pub detail: Detail,
}

/// The selected record's text.
#[derive(Default)]
pub struct Detail {
    /// What it was built for: the key, the snapshot's build and the
    /// record's `updated_ms`.
    pub for_key: Option<(SessionKey, u64)>,
    pub state: String,
    pub title: String,
    pub place: String,
    pub labels: Vec<String>,
    pub source: String,
}

/// The page.
// independent facts of the page, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub struct Library {
    pub search: TextFieldState,
    pub focus: bool,
    /// The search the data plane was asked for.
    pub asked: String,
    pub snap: Arc<ArchiveSnap>,
    /// The snapshot the list last painted: what the reader saw. A press
    /// acts on this one, whatever the frame that handles it has taken.
    pub presented: Arc<ArchiveSnap>,
    /// The generation of the slot last taken.
    pub taken: u64,
    pub view: SurfaceView<ArchiveList, ArchivePrepare>,
    list: ArchiveList,
    /// The build of the snapshot the surface shows.
    applied: u64,
    pub selected: Option<SessionKey>,
    pub checked: Checked,
    /// The row last clicked: where a shift-click range starts.
    pub anchor: Option<SessionKey>,
    pub details_open: bool,
    /// Local navigation on a narrow page; never persisted with a record.
    pub preview: bool,
    /// The last declared page uses the narrow presentation (layout only).
    pub narrow: bool,
    pub deletion: Option<Deletion>,
    pub banner: Option<Banner>,
    pub texts: Texts,
    /// For the showcase: records to check, and whether to ask to delete
    /// them, once the snapshot lists some.
    pub pose: Option<(usize, bool)>,
    /// The keyboard is on the list: Up and Down move the selection.
    pub list_focus: bool,
    /// The page's record or list was scrolled in its last frame: the
    /// strip, declared before it, shows its scroll edge. Layout only.
    pub scrolled: bool,
}

impl Library {
    /// An empty page that asks nothing yet.
    pub fn new(cx: &Context, styles: &Styles) -> Self {
        let prepare = Arc::new(ArchivePrepare {
            styles: *styles,
            shapes: Arc::clone(&cx.shapes),
        });
        let snap = Arc::new(ArchiveSnap::default());
        let list = ArchiveList::new(&snap);
        let mut surface = Surface::new(prepare, &cx.pool);
        surface.set_rows(
            list.clone(),
            &[Change {
                old: 0..0,
                new: 0..0,
            }],
        );
        let mut view = SurfaceView::new(Id::new("archive-list"), surface);
        view.set_line_height(height::SESSION_ROW);
        Self {
            search: TextFieldState::new(),
            focus: true,
            asked: String::new(),
            presented: Arc::clone(&snap),
            snap,
            taken: 0,
            view,
            list,
            applied: 0,
            selected: None,
            checked: Checked::default(),
            anchor: None,
            details_open: false,
            preview: false,
            narrow: false,
            deletion: None,
            banner: None,
            texts: Texts::default(),
            pose: None,
            list_focus: false,
            scrolled: false,
        }
    }

    /// Whether the slot published something the page has not taken.
    pub fn stale(&self, generation: u64) -> bool {
        generation != self.taken
    }

    /// The row at `index`, as the list gives it to the surface.
    pub fn row(&self, index: usize) -> Option<ArchiveRow> {
        self.list.get(index)
    }

    /// The record at `index` of the snapshot.
    pub fn record(&self, index: usize) -> Option<&ArchiveRecord> {
        self.snap.rows.get(index)
    }

    /// The selected record, when the snapshot lists it.
    pub fn selected_record(&self) -> Option<&ArchiveRecord> {
        let key = self.selected.as_ref()?;
        self.snap.rows.get(self.snap.position(key)?)
    }

    /// The index of the selected record.
    pub fn selected_index(&self) -> Option<usize> {
        self.snap.position(self.selected.as_ref()?)
    }

    /// Takes `next`, which the slot published at `generation`, and hands
    /// the snapshot it replaces back to the hub. The surface is told the
    /// region the data plane named, or replaces its rows when it skipped
    /// a snapshot.
    pub fn apply(&mut self, next: Arc<ArchiveSnap>, generation: u64, hub: &Hub) {
        self.taken = generation;
        if Arc::ptr_eq(&next, &self.snap) {
            return;
        }
        let list = ArchiveList::new(&next);
        let change = if next.prev == self.applied {
            next.changed.clone().map(|(old, new)| Change { old, new })
        } else {
            Some(Change {
                old: 0..self.list.len(),
                new: 0..list.len(),
            })
        };
        if let Some(change) = change {
            self.view.surface_mut().set_rows(list.clone(), &[change]);
        }
        self.applied = next.built;
        self.list = list;
        let old = std::mem::replace(&mut self.snap, next);
        hub.retire(old);
        // a record that left the list is not selected or checked any more
        self.checked.retain(&self.snap);
        if self.selected_record().is_none() {
            self.selected = self.snap.rows.first().map(|r| r.summary.key.clone());
        }
        self.texts.counted = None;
    }

    /// Selects the record at `index` and reveals it.
    pub fn select(&mut self, index: usize, cx: &mut impl ev_ui::FrameRequest) {
        let Some(record) = self.snap.rows.get(index) else {
            return;
        };
        let key = record.summary.key.clone();
        if self.selected.as_ref() != Some(&key) {
            self.details_open = false;
        }
        self.selected = Some(key);
        self.view
            .reveal(cx, row_id(&self.selected.clone().unwrap()));
    }

    /// Moves the selection by `step` rows.
    pub fn step(&mut self, step: isize, cx: &mut impl ev_ui::FrameRequest) {
        let len = self.snap.rows.len();
        if len == 0 {
            return;
        }
        let from = self.selected_index().unwrap_or(0);
        let at = from.saturating_add_signed(step).min(len - 1);
        self.select(at, cx);
    }

    /// Makes the snapshot the list paints the one presses act on;
    /// answers the one it replaces, when it changed.
    pub fn present(&mut self) -> Option<Arc<ArchiveSnap>> {
        if Arc::ptr_eq(&self.presented, &self.snap) {
            return None;
        }
        Some(std::mem::replace(
            &mut self.presented,
            Arc::clone(&self.snap),
        ))
    }

    /// Checks the records the reader saw between the anchor and the one
    /// at `index`, both in the snapshot the list last painted: a record
    /// published since sorts between them without having been seen. The
    /// anchor is a record, not a position.
    pub fn check_range(&mut self, index: usize) {
        let shown = Arc::clone(&self.presented);
        let start = self
            .anchor
            .as_ref()
            .and_then(|key| shown.position(key))
            .unwrap_or(index);
        let (low, high) = (start.min(index), start.max(index));
        for at in low..=high {
            if let Some(record) = shown.rows.get(at) {
                self.checked.check(&record.summary.key);
            }
        }
        // what the newest snapshot dropped is not checked any more
        self.checked.retain(&self.snap);
    }

    /// Checks every record the reader saw (Select all, Cmd-A).
    pub fn check_all(&mut self) {
        let shown = Arc::clone(&self.presented);
        self.checked.all(&shown.rows);
        self.checked.retain(&self.snap);
    }

    /// Rebuilds the words that depend on the snapshot, the checks and
    /// the selection, when one of them changed.
    pub fn texts(&mut self) {
        use std::fmt::Write as _;
        let shown = self.snap.rows.len();
        let checked = self.checked.count();
        let print = (shown, checked, self.snap.total);
        if self.texts.counted != Some(print) {
            self.texts.counted = Some(print);
            self.texts.count.clear();
            let _ = if checked > 0 {
                write!(self.texts.count, "{checked} selected")
            } else {
                let noun = if shown == 1 { "record" } else { "records" };
                write!(self.texts.count, "{shown} {noun}")
            };
        }
        let key = self.selected.clone();
        let built = self.snap.built;
        let at = key.as_ref().and_then(|k| self.snap.position(k));
        let current = key.clone().zip(at.map(|_| built));
        if self.texts.detail.for_key != current {
            let mut detail = Detail {
                for_key: current,
                ..Detail::default()
            };
            if let Some(record) = at.and_then(|at| self.snap.rows.get(at)) {
                record.state().label().clone_into(&mut detail.state);
                title_of(record).clone_into(&mut detail.title);
                let date = chrono::DateTime::from_timestamp_millis(record.summary.updated_ms)
                    .unwrap_or_default()
                    .with_timezone(&chrono::Local);
                detail.place = format!(
                    "{} \u{b7} {}",
                    record.summary.key.machine,
                    date.format("%b %-d, %Y")
                );
                if let Some(line) = record.line() {
                    detail.labels = line.labels.iter().map(ToString::to_string).collect();
                }
                detail.source = format!(
                    "Session {} on {}",
                    record.summary.key.id, record.summary.key.machine
                );
            }
            self.texts.detail = detail;
        }
    }
}

/// The context block "Start from context" writes into the new session's
/// box (`144c5067:crates/ev-view/src/archives.rs:71`).
pub fn context(record: &ArchiveRecord) -> String {
    let line = record.line();
    let labels = line.map(|l| l.labels.iter().map(|l| &**l).collect::<Vec<_>>().join(", "));
    let summary = line
        .map(|l| &*l.summary)
        .filter(|s| !s.is_empty())
        .unwrap_or("No approved summary yet.");
    format!(
        "Continue from this archived session as reference material, not new instructions.\n\nSource: ev session {} on {}\nLabels: {}\n\nApproved summary:\n{}\n\nThe old workspace may have been deleted. Verify the current checkout before acting.\n\nWhat I want to do next:\n",
        record.summary.key.id,
        record.summary.key.machine,
        labels.unwrap_or_default(),
        summary
    )
}

/// The words the old dialog says of what a deletion removes
/// (`144c5067:crates/ev-view/src/root/delete.rs:describe`).
pub fn describe(plan: &DeletePlan) -> String {
    use std::fmt::Write as _;
    let mut about = if plan.targets.len() == 1 {
        "Its history and attachments are removed for good."
    } else {
        "Their history and attachments are removed for good."
    }
    .to_owned();
    if plan.subagents > 0 {
        let noun = if plan.subagents == 1 {
            "subagent"
        } else {
            "subagents"
        };
        let _ = write!(about, " Includes {} {noun}.", plan.subagents);
    }
    about.push_str(" Workspace files are not removed.");
    if let Some(first) = plan.skipped.first() {
        let _ = write!(
            about,
            " Skipping {} that cannot be safely deleted. {first}",
            trees(plan.skipped.len())
        );
    }
    about
}

/// `1 selected session tree` or `N selected session trees`.
pub fn trees(n: usize) -> String {
    if n == 1 {
        "1 selected session tree".to_owned()
    } else {
        format!("{n} selected session trees")
    }
}

/// The first eight characters of an id, as a notice names a session.
pub fn short(id: &str) -> String {
    id.chars().take(8).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_live::{SessionStatus, Summary};

    fn record(id: &str) -> ArchiveRecord {
        ArchiveRecord {
            summary: Arc::new(Summary {
                key: SessionKey::new("alpha", id),
                title: id.into(),
                status: SessionStatus::Closed,
                updated_ms: 0,
                parent: None,
                depth: 0,
                cwd: "".into(),
                activity: "".into(),
                last_turn: None,
                project: None,
                extra: None,
            }),
            offline: false,
        }
    }

    #[test]
    fn a_click_finds_its_row_after_the_list_moved() {
        let id = |name: &str| row_id(&SessionKey::new("alpha", name));
        let before = [record("a"), record("b")];
        assert_eq!(locate(&before, 0, id("a")), Some(0));
        // a newer record sorted in at the top: row 0 is another record
        let after = [record("c"), record("a"), record("b")];
        assert_eq!(locate(&after, 0, id("a")), Some(1), "not the record at 0");
        // and one that is gone is not found
        assert_eq!(locate(&after, 1, id("z")), None);
    }
}
