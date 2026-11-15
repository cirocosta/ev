//! The sidebar's rows: the directory's tree of summaries as a `RowList`
//! for a surface, and the changes between two directory snapshots as the
//! surface's `Change`s.
//!
//! A directory snapshot's rows are `Arc<Summary>`s that are shared with
//! the previous snapshot while the session did not change, so the diff
//! compares pointers and costs what changed, not the number of sessions.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use ev_live::{SessionKey, SessionStatus, Summary, Tree};
use ev_ui::surface::{Change, Row, RowList};
use rustc_hash::FxHasher;

use super::seen::SeenIndex;

/// How long a relative time stays the same label: rows are painted again
/// when the minute changes.
const MINUTE_MS: i64 = 60_000;

/// The id a session's row has in the sidebar surface, from its key.
pub fn row_id(key: &SessionKey) -> u64 {
    let mut hasher = FxHasher::default();
    key.machine.hash(&mut hasher);
    key.id.hash(&mut hasher);
    hasher.finish()
}

/// What a row's status word says, in the order that it presses.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Mark {
    /// An approval waits.
    Approval,
    /// A question waits.
    Question,
    /// A turn runs.
    Working,
    /// The viewer cannot list the session's machine.
    Offline,
    /// A turn finished since the reader looked.
    NewResult,
    /// Nothing to say: idle and seen, or closed.
    Quiet,
}

/// One row as the surface and its painter see it.
#[derive(Clone)]
pub struct SidebarRow {
    /// The session's summary.
    pub summary: Arc<Summary>,
    /// The session's machine cannot be listed: its row is dimmed.
    pub offline: bool,
    /// A turn finished since the reader looked.
    pub unread: bool,
    /// The time the row's age is measured to, in milliseconds.
    pub now_ms: i64,
    /// More than one machine lists sessions: rows name theirs.
    pub multi: bool,
    id: u64,
    rev: u32,
}

impl SidebarRow {
    /// The mark the row's status word shows: what waits, then whether the
    /// machine is out of reach, then a new result. A subagent's result is
    /// never new: its parent says what it did.
    pub fn mark(&self) -> Mark {
        match self.summary.status {
            SessionStatus::Approval => Mark::Approval,
            SessionStatus::Question => Mark::Question,
            _ if self.offline => Mark::Offline,
            SessionStatus::Running => Mark::Working,
            _ if self.unread => Mark::NewResult,
            _ => Mark::Quiet,
        }
    }

    fn new(summary: Arc<Summary>, now_ms: i64, multi: bool, marks: (bool, bool)) -> Self {
        let (offline, unread) = marks;
        let mut hasher = FxHasher::default();
        (offline, unread).hash(&mut hasher);
        summary.status.hash(&mut hasher);
        summary.updated_ms.hash(&mut hasher);
        summary.title.hash(&mut hasher);
        summary.activity.hash(&mut hasher);
        summary.depth.hash(&mut hasher);
        (now_ms / MINUTE_MS).hash(&mut hasher);
        multi.hash(&mut hasher);
        // the revision only has to differ when the content does: any
        // 32 bits of the hash do
        let rev = u32::try_from(hasher.finish() & u64::from(u32::MAX)).unwrap_or(0);
        Self {
            id: row_id(&summary.key),
            summary,
            offline,
            unread,
            now_ms,
            multi,
            rev,
        }
    }
}

impl Row for SidebarRow {
    fn id(&self) -> u64 {
        self.id
    }

    fn rev(&self) -> u32 {
        self.rev
    }

    fn depth(&self) -> u8 {
        self.summary.depth
    }
}

/// The directory's rows for a surface.
#[derive(Clone)]
pub struct SidebarList {
    rows: Tree<Arc<Summary>>,
    now_ms: i64,
    multi: bool,
    /// The machines that cannot be listed.
    offline: Arc<[Arc<str>]>,
    /// What the reader has seen.
    seen: Arc<SeenIndex>,
}

impl SidebarList {
    /// A list over `rows`, with ages measured to `now_ms`.
    pub fn new(rows: Tree<Arc<Summary>>, now_ms: i64, multi: bool) -> Self {
        Self {
            rows,
            now_ms,
            multi,
            offline: Arc::from([]),
            seen: Arc::default(),
        }
    }

    /// The same rows with other marks: which machines are out of reach,
    /// and what the reader has seen.
    #[must_use]
    pub fn with_marks(&self, offline: Arc<[Arc<str>]>, seen: Arc<SeenIndex>) -> Self {
        Self {
            offline,
            seen,
            ..self.clone()
        }
    }

    /// The machines that cannot be listed.
    pub fn offline(&self) -> &Arc<[Arc<str>]> {
        &self.offline
    }

    /// What the reader has seen.
    pub fn seen(&self) -> &Arc<SeenIndex> {
        &self.seen
    }

    /// The summary at `index`.
    pub fn summary(&self, index: usize) -> Option<&Arc<Summary>> {
        self.rows.get(index)
    }

    /// The rows.
    pub fn rows(&self) -> &Tree<Arc<Summary>> {
        &self.rows
    }

    /// The time ages are measured to.
    pub fn now_ms(&self) -> i64 {
        self.now_ms
    }

    /// Whether rows name their machine.
    pub fn multi(&self) -> bool {
        self.multi
    }
}

impl RowList for SidebarList {
    type Row = SidebarRow;

    fn len(&self) -> usize {
        self.rows.len()
    }

    fn get(&self, index: usize) -> Option<SidebarRow> {
        let summary = self.rows.get(index)?;
        let offline = self.offline.iter().any(|m| **m == *summary.key.machine);
        let unread = summary.status == SessionStatus::Idle
            && summary.parent.is_none()
            && self.seen.unread(&summary.key, summary.updated_ms);
        Some(SidebarRow::new(
            Arc::clone(summary),
            self.now_ms,
            self.multi,
            (offline, unread),
        ))
    }
}

/// What differs between two lists, as changes for `Surface::set_rows`,
/// pushed onto `out`. The directory's `Tree::diff` skips every subtree
/// the two snapshots share.
pub fn diff(old: &SidebarList, new: &SidebarList, out: &mut Vec<Change>) {
    out.clear();
    if old.multi != new.multi
        || old.now_ms / MINUTE_MS != new.now_ms / MINUTE_MS
        || old.offline != new.offline
    {
        // every row's content depends on these: one change covers the lot
        out.push(Change {
            old: 0..old.len(),
            new: 0..new.len(),
        });
        return;
    }
    new.rows.diff(&old.rows, Arc::ptr_eq, |change| {
        out.push(Change {
            old: change.old,
            new: change.new,
        });
    });
}

/// The age of `updated_ms` as of `now_ms`: `now`, `5m`, `3h`, `2d`, `6w`,
/// `1y`. A time in the future reads as `now`. Written into `out`.
pub fn age(now_ms: i64, updated_ms: i64, out: &mut String) {
    use std::fmt::Write as _;
    out.clear();
    let seconds = (now_ms - updated_ms).max(0) / 1000;
    let _ = match seconds {
        0..=59 => write!(out, "now"),
        60..=3599 => write!(out, "{}m", seconds / 60),
        3600..=86_399 => write!(out, "{}h", seconds / 3600),
        86_400..=1_209_599 => write!(out, "{}d", seconds / 86_400),
        1_209_600..=31_535_999 => write!(out, "{}w", seconds / 604_800),
        _ => write!(out, "{}y", seconds / 31_536_000),
    };
}

#[cfg(test)]
mod tests {
    use ev_live::SessionStatus;

    use super::*;

    fn summary(n: usize, status: SessionStatus) -> Arc<Summary> {
        Arc::new(Summary {
            key: SessionKey::new("m", &format!("s{n}")),
            title: format!("title {n}").into(),
            status,
            updated_ms: 1000 * i64::try_from(n).unwrap_or(0),
            parent: None,
            depth: 0,
            cwd: "".into(),
            activity: "".into(),
            last_turn: None,
            project: None,
            extra: None,
        })
    }

    fn list(rows: &[Arc<Summary>]) -> SidebarList {
        let mut tree = Tree::new();
        for row in rows {
            tree.push(Arc::clone(row));
        }
        SidebarList::new(tree, 10_000_000, false)
    }

    #[test]
    fn the_diff_names_only_the_rows_that_changed() {
        let rows: Vec<_> = (0..200).map(|n| summary(n, SessionStatus::Idle)).collect();
        let old = list(&rows);
        let mut edited = old.clone();
        let mut tree = edited.rows.clone();
        tree.set(120, summary(120, SessionStatus::Running));
        edited.rows = tree;
        let mut out = Vec::new();
        diff(&old, &edited, &mut out);
        assert_eq!(
            out,
            vec![Change {
                old: 120..121,
                new: 120..121
            }]
        );
        diff(&old, &old, &mut out);
        assert_eq!(out, []);
    }

    #[test]
    fn a_new_minute_or_a_second_machine_changes_every_row() {
        let rows: Vec<_> = (0..5).map(|n| summary(n, SessionStatus::Idle)).collect();
        let old = list(&rows);
        let mut later = old.clone();
        later.now_ms += 2 * MINUTE_MS;
        let mut out = Vec::new();
        diff(&old, &later, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].new, 0..5);
        let a = old.get(1).expect("row");
        let b = later.get(1).expect("row");
        assert_ne!(a.rev(), b.rev(), "the label may differ, so the rev does");
        assert_eq!(a.id(), b.id(), "the id is the session's");
    }

    #[test]
    fn row_ids_differ_by_machine_and_id_and_are_stable() {
        let a = SessionKey::new("alpha", "s1");
        assert_eq!(row_id(&a), row_id(&SessionKey::new("alpha", "s1")));
        assert_ne!(row_id(&a), row_id(&SessionKey::new("beta", "s1")));
        assert_ne!(row_id(&a), row_id(&SessionKey::new("alpha", "s2")));
    }

    #[test]
    fn ages_read_as_the_product_writes_them() {
        let mut out = String::new();
        let now = 1_000_000_000;
        for (before_ms, want) in [
            (0, "now"),
            (59_000, "now"),
            (60_000, "1m"),
            (5 * 60_000, "5m"),
            (3_600_000, "1h"),
            (23 * 3_600_000, "23h"),
            (86_400_000, "1d"),
            (6 * 86_400_000, "6d"),
            (14 * 86_400_000, "2w"),
            (400 * 86_400_000, "1y"),
            (-5000, "now"),
        ] {
            age(now, now - before_ms, &mut out);
            assert_eq!(out, want, "{before_ms}");
        }
    }
}
