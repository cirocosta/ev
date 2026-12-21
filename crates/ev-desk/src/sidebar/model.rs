//! The sidebar's rows: the directory's `shown` tree as a `RowList`
//! for a surface, and the changes between two directory snapshots as the
//! surface's `Change`s.
//!
//! The hub builds the rows, one for each top session, and filters them.
//! They are shared with the previous snapshot while the session did not
//! change, so the diff compares pointers and costs what changed, not the
//! number of sessions.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use ev_live::SidebarRow as Shown;
use ev_live::{Attention, Descendants, SessionKey, SessionStatus, Summary, Tree};
use ev_ui::surface::{Change, Row, RowList};
use rustc_hash::FxHasher;

use super::paint::{PROJECT, mark_word};
use super::seen::SeenIndex;

/// How long a relative time stays the same label: rows are painted again
/// when the minute changes.
const MINUTE_MS: i64 = 60_000;

pub(super) fn display_title(title: &str) -> &str {
    if title.is_empty() {
        "No input yet"
    } else {
        title
    }
}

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
    /// The last turn failed.
    Failed,
    /// Nothing to say: idle and seen, or closed.
    Quiet,
}

/// How hard a mark presses, most first: the old viewer's order, with an
/// unreachable machine after what waits for the reader.
fn pressing(mark: Mark) -> u8 {
    match mark {
        Mark::Approval => 0,
        Mark::Question => 1,
        Mark::Offline => 2,
        Mark::NewResult => 3,
        Mark::Working => 4,
        Mark::Failed => 5,
        Mark::Quiet => 6,
    }
}

/// The mark a row shows for its own and the most pressing mark of the
/// sessions it started (old `attention::shown`): their work does not
/// outrank the row's own failed turn.
pub fn shown(own: Mark, below: Mark) -> Mark {
    match (own, below) {
        (Mark::Failed, Mark::Working) => own,
        _ if pressing(below) < pressing(own) => below,
        _ => own,
    }
}

/// The mark of what a session started. It reads only state: a descendant
/// is a subagent, whose result is never new, so no record of what the
/// reader saw takes part.
fn below_mark(below: &Descendants) -> Mark {
    match below.strongest {
        Attention::Approval => Mark::Approval,
        Attention::Question => Mark::Question,
        Attention::Running => Mark::Working,
        Attention::Quiet => Mark::Quiet,
    }
}

/// One row as the surface and its painter see it.
#[derive(Clone)]
// independent facts of one row, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub struct SidebarRow {
    pub summary: Arc<Summary>,
    pub(super) project_name: Option<Arc<str>>,
    /// The session's machine cannot be listed: its row is dimmed.
    pub offline: bool,
    /// A turn finished since the reader looked.
    pub unread: bool,
    /// The time the row's age is measured to, in milliseconds.
    pub now_ms: i64,
    /// The session is on another machine than the reader's own, and there
    /// is more than one: the row names it.
    pub elsewhere: bool,
    /// What the sessions this one started add up to.
    pub descendants: Descendants,
    /// The row sits on a card: it is the session on screen or the row the
    /// keyboard is on.
    pub lit: bool,
    id: u64,
    rev: u32,
}

impl SidebarRow {
    /// The mark the row's status word shows: what waits, then whether the
    /// machine is out of reach, then a new result. A subagent's result is
    /// never new: its parent says what it did.
    pub fn mark(&self) -> Mark {
        shown(self.own_mark(), below_mark(&self.descendants))
    }

    /// The mark of the session itself, without what it started.
    pub fn own_mark(&self) -> Mark {
        match self.summary.status {
            SessionStatus::Approval => Mark::Approval,
            SessionStatus::Question => Mark::Question,
            _ if self.offline => Mark::Offline,
            SessionStatus::Running => Mark::Working,
            SessionStatus::Idle
                if self
                    .summary
                    .last_turn
                    .as_ref()
                    .is_some_and(|turn| turn.end == ev_live::TurnEnd::Failed) =>
            {
                Mark::Failed
            }
            _ if self.unread => Mark::NewResult,
            _ => Mark::Quiet,
        }
    }

    /// The project as the row's facts name it.
    fn project(&self) -> &str {
        match &self.project_name {
            Some(name) => name,
            None if self.summary.project.is_some() => "Project unavailable",
            None => PROJECT,
        }
    }

    /// Writes all the row knows into `out`: what a screen reader says,
    /// which the one line on screen has no room for.
    pub(crate) fn label(&self, out: &mut String) {
        use std::fmt::Write as _;
        out.clear();
        out.push_str(display_title(&self.summary.title));
        let mark = self.mark();
        // the row's own failure stays said under a louder word from below
        let failed =
            (mark != Mark::Failed && self.own_mark() == Mark::Failed).then_some(Mark::Failed);
        for (word, _) in [Some(mark), failed]
            .into_iter()
            .flatten()
            .filter_map(mark_word)
        {
            let _ = write!(out, ", {word}");
        }
        let _ = match self.descendants.failed {
            0 => Ok(()),
            1 => write!(out, ", 1 child failed"),
            n => write!(out, ", {n} children failed"),
        };
        let _ = write!(out, ", {}, {}, ", self.summary.key.machine, self.project());
        let mut when = String::new();
        age(self.now_ms, self.summary.updated_ms, &mut when);
        out.push_str(&when);
    }

    fn new(
        (summary, descendants): (Arc<Summary>, Descendants),
        now_ms: i64,
        (offline, unread, elsewhere, lit): (bool, bool, bool, &[Option<u64>; 2]),
        project_name: Option<Arc<str>>,
    ) -> Self {
        let id = row_id(&summary.key);
        let lit = lit.contains(&Some(id));
        let mut hasher = FxHasher::default();
        summary.key.hash(&mut hasher);
        (offline, unread, elsewhere, lit).hash(&mut hasher);
        summary.status.hash(&mut hasher);
        summary.updated_ms.hash(&mut hasher);
        summary.title.hash(&mut hasher);
        summary.activity.hash(&mut hasher);
        (summary.project.is_some(), &project_name).hash(&mut hasher);
        (now_ms / MINUTE_MS).hash(&mut hasher);
        (descendants.count, descendants.failed, descendants.strongest).hash(&mut hasher);
        // the revision only has to differ when the content does: any
        // 32 bits of the hash do
        let rev = u32::try_from(hasher.finish() & u64::from(u32::MAX)).unwrap_or(0);
        Self {
            summary,
            project_name,
            offline,
            unread,
            now_ms,
            elsewhere,
            descendants,
            lit,
            id,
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
        0
    }
}

/// The directory's rows for a surface.
#[derive(Clone)]
pub struct SidebarList {
    rows: Tree<Shown>,
    pub(super) project_names: super::ProjectNames,
    now_ms: i64,
    /// The reader's own machine, when there are others to name.
    home: Option<Arc<str>>,
    /// The machines that cannot be listed.
    offline: Arc<[Arc<str>]>,
    /// What the reader has seen.
    seen: Arc<SeenIndex>,
    /// The ids of the rows that sit on a card: the session on screen and
    /// the row the keyboard is on.
    lit: [Option<u64>; 2],
}

impl SidebarList {
    /// A list over `rows`, with ages measured to `now_ms`; rows of other
    /// machines than `home` name theirs.
    pub fn new(rows: Tree<Shown>, now_ms: i64, home: Option<Arc<str>>) -> Self {
        Self {
            rows,
            project_names: Arc::default(),
            now_ms,
            home,
            offline: Arc::from([]),
            seen: Arc::default(),
            lit: [None; 2],
        }
    }

    /// The same rows, with the rows of ids `lit` on a card.
    #[must_use]
    pub fn with_lit(&self, lit: [Option<u64>; 2]) -> Self {
        Self {
            lit,
            ..self.clone()
        }
    }

    /// The ids of the rows on a card.
    pub fn lit(&self) -> [Option<u64>; 2] {
        self.lit
    }

    /// The same list over `rows`, which hold the same sessions in the
    /// same order.
    #[must_use]
    pub fn with_rows(&self, rows: Tree<Shown>) -> Self {
        Self {
            rows,
            ..self.clone()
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

    pub(super) fn id_at(&self, index: usize) -> Option<u64> {
        self.rows.get(index).map(|row| row_id(&row.summary.key))
    }

    /// The session at `index`.
    pub fn summary(&self, index: usize) -> Option<&Arc<Summary>> {
        self.rows.get(index).map(|row| &row.summary)
    }

    /// The rows.
    pub fn rows(&self) -> &Tree<Shown> {
        &self.rows
    }

    /// The time ages are measured to.
    pub fn now_ms(&self) -> i64 {
        self.now_ms
    }

    /// The same list with ages measured to `now_ms`.
    #[must_use]
    pub fn with_now_ms(&self, now_ms: i64) -> Self {
        Self {
            now_ms,
            ..self.clone()
        }
    }
}

impl RowList for SidebarList {
    type Row = SidebarRow;

    fn len(&self) -> usize {
        self.rows.len()
    }

    fn get(&self, index: usize) -> Option<SidebarRow> {
        let shown = self.rows.get(index)?;
        let summary = Arc::clone(&shown.summary);
        let offline = self.offline.iter().any(|m| **m == *summary.key.machine);
        let elsewhere = self
            .home
            .as_ref()
            .is_some_and(|home| *home != summary.key.machine);
        let unread = summary.status == SessionStatus::Idle
            && summary.parent.is_none()
            && self.seen.unread(&summary.key, summary.updated_ms);
        let project_name = summary.project.as_ref().and_then(|id| {
            let at = self
                .project_names
                .binary_search_by(|(key, _)| key.cmp(id))
                .ok()?;
            Some(Arc::clone(&self.project_names[at].1))
        });
        Some(SidebarRow::new(
            (summary, shown.descendants),
            self.now_ms,
            (offline, unread, elsewhere, &self.lit),
            project_name,
        ))
    }
}

/// What differs between two lists, as changes for `Surface::set_rows`,
/// pushed onto `out`. The directory's `Tree::diff` skips every subtree
/// the two snapshots share.
pub fn diff(old: &SidebarList, new: &SidebarList, out: &mut Vec<Change>) {
    out.clear();
    if old.home != new.home
        || old.now_ms / MINUTE_MS != new.now_ms / MINUTE_MS
        || old.offline != new.offline
        || old.lit != new.lit
    {
        // every row's content depends on these: one change covers the lot
        out.push(Change {
            old: 0..old.len(),
            new: 0..new.len(),
        });
        return;
    }
    new.rows.diff(&old.rows, Shown::same, |change| {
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
    use ev_live::{Directory, SessionStatus};

    use super::*;

    fn summary(n: usize, status: SessionStatus, parent: Option<usize>) -> Summary {
        Summary {
            key: SessionKey::new("m", &format!("s{n}")),
            title: format!("title {n}").into(),
            status,
            updated_ms: 1000 * i64::try_from(n).unwrap_or(0),
            parent: parent.map(|p| SessionKey::new("m", &format!("s{p}"))),
            depth: 0,
            cwd: "".into(),
            activity: "".into(),
            last_turn: None,
            project: None,
            extra: None,
        }
    }

    fn shown(directory: &mut Directory) -> SidebarList {
        SidebarList::new(directory.snapshot().shown.clone(), 10_000_000, None)
    }

    #[test]
    fn a_row_shows_its_own_mark_or_the_more_pressing_one_below_it() {
        use Mark::{Approval, Failed, NewResult, Offline, Question, Quiet, Working};
        assert_eq!(super::shown(Quiet, Approval), Approval);
        assert_eq!(super::shown(NewResult, Question), Question);
        assert_eq!(super::shown(Working, NewResult), NewResult);
        assert_eq!(super::shown(Quiet, Working), Working);
        assert_eq!(super::shown(Quiet, Failed), Failed);
        assert_eq!(super::shown(Approval, Working), Approval);
        // work below does not outrank the row's own failed turn
        assert_eq!(super::shown(Failed, Working), Failed);
        assert_eq!(super::shown(Working, Failed), Working);
        // an unreachable machine outranks all but what waits for the reader
        assert_eq!(super::shown(Offline, Working), Offline);
        assert_eq!(super::shown(Offline, Question), Question);
    }

    #[test]
    fn the_diff_names_only_the_rows_that_changed() {
        let machine: Arc<str> = "m".into();
        let mut directory = Directory::new();
        let mut all: Vec<_> = (0..200)
            .map(|n| summary(n, SessionStatus::Idle, None))
            .collect();
        directory.relist(&machine, &all);
        let old = shown(&mut directory);
        all[120] = summary(120, SessionStatus::Running, None);
        directory.relist(&machine, &all);
        let edited = shown(&mut directory);
        let mut out = Vec::new();
        diff(&old, &edited, &mut out);
        // the running session sorts first: only the rows it passed move
        assert!(
            !out.is_empty() && out.iter().all(|c| c.new.end <= 121),
            "{out:?}"
        );
        diff(&old, &old, &mut out);
        assert_eq!(out, []);
    }

    #[test]
    fn a_new_minute_or_a_second_machine_changes_every_row() {
        let mut directory = Directory::new();
        let all: Vec<_> = (0..5)
            .map(|n| summary(n, SessionStatus::Idle, None))
            .collect();
        directory.relist(&"m".into(), &all);
        let old = shown(&mut directory);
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
