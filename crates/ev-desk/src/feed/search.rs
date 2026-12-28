//! Search in a feed: the state of the "Search this chat" field, the worker
//! that scans a snapshot's rows, and the matches it publishes.
//!
//! The UI thread never reads the rows to search. [`Search::start`] hands
//! the worker an `Arc` of the snapshot's rows and the query; changing the
//! query sets the running scan's cancel flag, and the result of a scan
//! that is no longer the newest is dropped: a scan publishes only while
//! its generation is the requested one, which it checks under the lock
//! that holds the result, so a scan that was replaced after its last
//! cancellation check cannot overwrite the newest result. A finished scan leaves a
//! [`MatchSet`] (row id and byte range of each match, in row order, with
//! each row's matches findable by id) and wakes the UI, which swaps it in:
//! a frame's work is the rows in view looking their own matches up. The
//! UI thread's own reads of rows (finding a match's row to open what
//! hides it, refreshing the rows near the view) are counted in
//! [`Search::ui_rows`].
//!
//! The field lives in the find bar that floats over the feed
//! (`chrome::search`): Enter and Shift-Enter move between matches there,
//! `n` and `N` while the feed has the keyboard, and Esc in either closes
//! the search and gives the keyboard back to where it was when the search
//! began ([`Back`]).

use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ev_host::Waker;
use ev_live::{Row as LiveRow, Tree};
use ev_ui::TextFieldState;
use ev_ui::surface::Anchor;
use rustc_hash::FxHashMap;

use super::paint::find;

/// The most matches counted: past it the count reads `100,000+`.
pub const CAP: usize = 100_000;
/// The bits that number a match of a row, or none, below its stamp.
const NUMBER_BITS: u32 = 17;
const _: () = assert!(CAP < 1 << NUMBER_BITS);
/// The longest query, in bytes.
const QUERY_LIMIT: usize = 4096;

/// One place the query occurs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    /// The row's id.
    pub row: u64,
    /// Its index in the snapshot that was searched: a hint, which a newer
    /// snapshot can move.
    pub index: u32,
    /// The bytes of the row's text.
    pub range: Range<u32>,
}

/// The matches of one scan.
#[derive(Debug, Default)]
pub struct MatchSet {
    matches: Vec<Match>,
    /// Each row's matches: the range of `matches` that belongs to it, and
    /// a stamp that changes when they do, which the row's paint depends on.
    by_row: FxHashMap<u64, (Range<usize>, u32)>,
    capped: bool,
    /// Tells two sets apart.
    epoch: u64,
}

static EPOCHS: AtomicU64 = AtomicU64::new(1);

impl MatchSet {
    /// A set of `matches`, which come in row order. A row whose matches
    /// are those it had in `before` keeps its stamp.
    #[allow(clippy::cast_possible_truncation)] // a stamp may wrap
    pub fn new(matches: Vec<Match>, capped: bool, before: &Self) -> Self {
        let epoch = EPOCHS.fetch_add(1, Ordering::Relaxed);
        let mut by_row = FxHashMap::default();
        let mut start = 0;
        for list in matches.chunk_by(|a, b| a.row == b.row) {
            let row = list[0].row;
            let kept = before.by_row.get(&row).filter(|(range, _)| {
                let was = before.matches[range.clone()].iter();
                was.map(|m| &m.range).eq(list.iter().map(|m| &m.range))
            });
            let stamp = kept.map_or(epoch as u32, |(_, stamp)| *stamp);
            by_row.insert(row, (start..start + list.len(), stamp));
            start += list.len();
        }
        Self {
            matches,
            by_row,
            capped,
            epoch,
        }
    }

    /// How many matches.
    pub fn len(&self) -> usize {
        self.matches.len()
    }

    /// Whether nothing matched.
    pub fn is_empty(&self) -> bool {
        self.matches.is_empty()
    }

    /// The scan stopped at [`CAP`].
    pub fn capped(&self) -> bool {
        self.capped
    }

    /// Tells this set from every other.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// The match numbered `at`.
    pub fn get(&self, at: usize) -> Option<&Match> {
        self.matches.get(at)
    }

    /// The matches in a row, and the number of the first among all.
    pub fn in_row(&self, row: u64) -> Option<(usize, &[Match])> {
        let (range, _) = self.by_row.get(&row)?;
        Some((range.start, &self.matches[range.clone()]))
    }

    /// The number of `was` in this set: the match with its row and bytes,
    /// else the nearest one that follows it (by the place it had), else the
    /// last. `None` for a set with no match.
    pub fn again(&self, was: &Match) -> Option<usize> {
        if let Some((first, list)) = self.in_row(was.row)
            && let Some(at) = list.iter().position(|m| m.range == was.range)
        {
            return Some(first + at);
        }
        let place = (was.index, was.range.start);
        let at = self
            .matches
            .partition_point(|m| (m.index, m.range.start) < place);
        (!self.matches.is_empty()).then(|| at.min(self.matches.len() - 1))
    }

    /// The number of the first match at or after row index `index`.
    pub fn first_from(&self, index: usize) -> Option<usize> {
        let at = self.matches.partition_point(|m| (m.index as usize) < index);
        (at < self.matches.len()).then_some(at)
    }

    pub(super) fn before_row(&self, index: usize) -> &[Match] {
        &self.matches[..self.first_from(index).unwrap_or(self.len())]
    }
}

/// Where the keyboard goes back to when a search closes: where it was
/// when the search began.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Back {
    /// A node of the window (the composer, the feed, the draft editor),
    /// as `Ui::focused` named it; the composer when it is gone.
    Node(ev_ui::Id),
    /// A tab of a view (a file, a terminal) that covered the
    /// conversation: it shows again and takes the keyboard.
    View(u64),
    /// Nowhere in particular: the composer.
    #[default]
    Composer,
}

/// What a list paints of a search: the matches, and the one the reader is
/// on.
#[derive(Clone, Debug, Default)]
pub struct Look {
    pub set: Arc<MatchSet>,
    pub current: Option<usize>,
}

/// A row's share of a [`Look`].
#[derive(Clone, Debug)]
pub struct Found {
    set: Arc<MatchSet>,
    first: usize,
    len: usize,
    stamp: u32,
    current: Option<usize>,
}

impl Found {
    /// The row's matches in `look`, if it has any.
    pub fn of(look: &Look, row: u64) -> Option<Self> {
        let (range, stamp) = look.set.by_row.get(&row)?;
        Some(Self {
            set: Arc::clone(&look.set),
            first: range.start,
            len: range.len(),
            stamp: *stamp,
            current: look.current,
        })
    }

    /// The bytes of each match in the row's text, and whether it is the
    /// one the reader is on.
    pub fn ranges(&self) -> impl Iterator<Item = (Range<u32>, bool)> + '_ {
        (self.first..self.first + self.len).filter_map(|at| {
            let found = self.set.get(at)?;
            Some((found.range.clone(), self.current == Some(at)))
        })
    }

    /// A number that differs whenever what the row paints of the search
    /// does, and only then: a new scan with the same matches keeps it.
    #[allow(clippy::cast_possible_truncation)] // see NUMBER_BITS
    pub fn print(&self) -> u32 {
        let row = self.first..self.first + self.len;
        let current = self.current.filter(|at| row.contains(at));
        let number = current.map_or(0, |at| (at - self.first + 1) as u32);
        (self.stamp << NUMBER_BITS) | number
    }
}

/// What the worker leaves for the UI, and which scan it may come from.
#[derive(Default)]
struct Slot {
    /// The generation of the scan that is wanted: a scan publishes only
    /// while it is this one, and checks it under the same lock that it
    /// publishes under.
    requested: u64,
    /// The requested scan's result. A new request clears it under this lock.
    done: Option<MatchSet>,
}

/// What the worker leaves for the UI.
#[derive(Default)]
struct Shared {
    slot: Mutex<Slot>,
    ready: AtomicBool,
    scanned: AtomicU64,
    /// Scans that ended, however they did (tests wait on it).
    #[cfg(test)]
    finished: AtomicU64,
}

/// Whether changed rows require another scan. A ready refresh cannot be
/// deferred by a later replay update: it may belong to a query that was
/// still scanning when that update arrived.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Refresh {
    #[default]
    Clean,
    Held,
    Ready,
}

/// The state of a feed's search.
// independent switches of the field, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub struct Search {
    /// The text field of the query.
    pub field: TextFieldState,
    /// The query the matches are for.
    query: String,
    generation: u64,
    cancel: Arc<AtomicBool>,
    shared: Arc<Shared>,
    waker: Waker,
    set: Arc<MatchSet>,
    current: Option<usize>,
    /// A scan runs.
    scanning: bool,
    /// The reader has not seen the first match of the query yet.
    jump: bool,
    /// The match the reader is on when a scan of the same query began:
    /// found again in the new matches by its row and bytes, so the
    /// selection stays where it was while the numbers around it move.
    /// `index` is the hint of where it was, for the nearest one that
    /// follows when it is gone.
    selected: Option<Match>,
    /// Focus the field in the next frame.
    focus: bool,
    /// Where the keyboard goes when the search closes.
    back: Back,
    /// Where the reader was when search began.
    saved: Anchor,
    /// Rows the UI thread read for the search.
    #[cfg(feature = "probe")]
    ui_rows: u64,
    /// The snapshot changed since the last scan began.
    refresh: Refresh,
    /// Rows still unchanged since the latest scan began. Adopted snapshots
    /// can shorten this prefix even before the worker publishes its result.
    prefix: usize,
    /// The words beside the field.
    count: String,
    /// Called by a scan after its final cancellation check, with its
    /// generation, before it publishes: a test parks a scan there.
    #[cfg(test)]
    hook: Option<Arc<dyn Fn(u64) + Send + Sync>>,
    #[cfg(test)]
    finished_hook: Option<Arc<dyn Fn(u64) + Send + Sync>>,
}

impl Search {
    /// The text of the field, which is cut at [`QUERY_LIMIT`].
    pub(crate) fn take_query(&mut self) -> String {
        let text = self.field.text();
        let query = text[..text.floor_char_boundary(QUERY_LIMIT)].to_owned();
        if query.len() < text.len() {
            self.field.set_text(&query);
        }
        query
    }

    /// A search that starts where the reader is (`saved`) and gives the
    /// keyboard back to `back` when it closes.
    pub fn new(waker: Waker, saved: Anchor, back: Back) -> Self {
        Self {
            field: TextFieldState::default(),
            query: String::new(),
            generation: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            shared: Arc::new(Shared::default()),
            waker,
            set: Arc::new(MatchSet::default()),
            current: None,
            scanning: false,
            jump: false,
            selected: None,
            focus: true,
            back,
            saved,
            #[cfg(feature = "probe")]
            ui_rows: 0,
            refresh: Refresh::Clean,
            prefix: 0,
            count: String::new(),
            #[cfg(test)]
            hook: None,
            #[cfg(test)]
            finished_hook: None,
        }
    }

    /// Scans `rows` for `query`, instead of any scan that runs. The scan
    /// runs on its own thread.
    ///
    /// A query that differs from the one the matches are for starts over:
    /// nothing is selected and the reader is taken to the first match when
    /// the scan is done. The same query is a refresh of its matches (the
    /// snapshot moved): the selected match stays selected, found again by
    /// its row and bytes, and the reader is not moved.
    pub fn start(&mut self, rows: Tree<LiveRow>, query: &str) {
        self.launch(rows, query, 0);
    }

    /// Only the feed tracks changes between scans. A typed query or a
    /// replacement Markdown preview always starts at row zero.
    pub(super) fn refresh_rows(&mut self, rows: Tree<LiveRow>) {
        debug_assert!(!self.scanning);
        self.launch(rows, &self.query.clone(), self.prefix);
    }

    fn launch(&mut self, rows: Tree<LiveRow>, query: &str, prefix: usize) {
        let refresh = !query.is_empty() && query == self.query;
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.generation += 1;
        self.refresh = Refresh::Clean;
        self.prefix = rows.len();
        // from here on no older scan can publish, and what one published
        // and the UI did not take is dropped: both under one lock
        if let Ok(mut slot) = self.shared.slot.lock() {
            slot.requested = self.generation;
            slot.done = None;
            self.shared.ready.store(false, Ordering::Release);
        }
        if refresh {
            // a refresh that follows another, before the first was taken,
            // keeps what the first noted
            if self.selected.is_none() {
                self.selected = self.current.and_then(|at| self.set.get(at)).cloned();
            }
        } else {
            query.clone_into(&mut self.query);
            self.jump = true;
            self.current = None;
            self.selected = None;
        }
        if query.is_empty() {
            self.scanning = false;
            self.set = Arc::new(MatchSet::default());
            self.recount();
            return;
        }
        self.scanning = true;
        self.recount();
        let (generation, query) = (self.generation, query.to_owned());
        let before = Arc::clone(&self.set);
        let (cancel, shared, waker) = (
            Arc::clone(&self.cancel),
            Arc::clone(&self.shared),
            self.waker.clone(),
        );
        #[cfg(test)]
        let hook = self.hook.clone();
        #[cfg(test)]
        let finished_hook = self.finished_hook.clone();
        let spawned = std::thread::Builder::new()
            .name("feed-search".into())
            .spawn(move || {
                if let Some(set) = find::scan(
                    &rows,
                    &query,
                    CAP,
                    &cancel,
                    &shared.scanned,
                    &before,
                    prefix,
                ) {
                    #[cfg(test)]
                    if let Some(hook) = &hook {
                        hook(generation);
                    }
                    // validating the generation and publishing are one step:
                    // a scan replaced after its last cancellation check
                    // finds that out here and drops its matches
                    let published = shared.slot.lock().is_ok_and(|mut slot| {
                        let current = slot.requested == generation;
                        if current {
                            slot.done = Some(set);
                            shared.ready.store(true, Ordering::Release);
                        }
                        current
                    });
                    if published {
                        waker.wake();
                    }
                }
                #[cfg(test)]
                shared.finished.fetch_add(1, Ordering::SeqCst);
                #[cfg(test)]
                if let Some(finished) = finished_hook {
                    finished(generation);
                }
            });
        if spawned.is_err() {
            self.scanning = false;
            self.prefix = 0;
        }
    }

    /// Takes the newest scan's result, if one finished since the last
    /// call. Returns the set that was replaced and whether the reader
    /// should be taken to the first match.
    pub fn poll(&mut self) -> Option<Arc<MatchSet>> {
        if !self.shared.ready.swap(false, Ordering::Acquire) {
            return None;
        }
        let set = self.shared.slot.lock().ok()?.done.take()?;
        self.scanning = false;
        let old = std::mem::replace(&mut self.set, Arc::new(set));
        // a newer scan of the same query (the snapshot moved) keeps the
        // match the reader is on, whatever its number is now; a new query
        // started with nothing selected
        if let Some(was) = self.selected.take() {
            self.current = self.set.again(&was);
        }
        self.recount();
        Some(old)
    }

    /// Whether a finished scan waits to be taken.
    pub fn ready(&self) -> bool {
        self.shared.ready.load(Ordering::Acquire)
    }

    /// Rows the worker read, over all scans.
    pub fn scanned(&self) -> u64 {
        self.shared.scanned.load(Ordering::Relaxed)
    }

    /// Rows the UI thread read for the search.
    #[cfg(feature = "probe")]
    pub fn ui_rows(&self) -> u64 {
        self.ui_rows
    }

    /// Counts rows the UI thread read.
    #[cfg(feature = "probe")]
    pub fn touched(&mut self, rows: usize) {
        self.ui_rows += rows as u64;
    }

    /// Counts rows the UI thread read: nothing without the `probe`
    /// feature.
    #[cfg(not(feature = "probe"))]
    pub fn touched(&mut self, _rows: usize) {}

    /// Adapts feed and Markdown searches to the shared find bar.
    pub fn bar_input(&mut self) -> crate::chrome::search::Input<'_> {
        let focus = self.take_focus();
        crate::chrome::search::Input {
            field: &mut self.field,
            count: &self.count,
            any: !self.set.is_empty(),
            focus,
        }
    }

    /// The matches of the newest scan.
    pub fn set(&self) -> &Arc<MatchSet> {
        &self.set
    }

    /// The query the matches are for.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The number of the match the reader is on.
    pub fn current(&self) -> Option<usize> {
        self.current
    }

    /// Whether the reader still has to be taken to the first match.
    pub fn take_jump(&mut self) -> bool {
        self.jump && !self.scanning && std::mem::take(&mut self.jump)
    }

    /// A scan runs.
    pub fn scanning(&self) -> bool {
        self.scanning
    }

    /// Moves to the next or the previous match, wrapping; returns it.
    /// While a new query is scanned the matches are still the old one's:
    /// there is none to go to.
    pub fn step(&mut self, forward: bool) -> Option<&Match> {
        if self.jump && self.scanning {
            return None;
        }
        let len = self.set.len();
        if len == 0 {
            return None;
        }
        let next = match (self.current, forward) {
            (None, true) => 0,
            (None, false) => len - 1,
            (Some(at), true) => (at + 1) % len,
            (Some(at), false) => (at + len - 1) % len,
        };
        self.current = Some(next);
        if self.selected.is_some() {
            // the scan that runs comes back to this match, not to the one
            // the reader was on when it began
            self.selected = self.set.get(next).cloned();
        }
        self.recount();
        self.set.get(next)
    }

    /// Puts the reader on the match numbered `at`.
    pub fn go_to(&mut self, at: usize) -> Option<&Match> {
        self.current = Some(at).filter(|&at| at < self.set.len());
        self.recount();
        self.current.and_then(|at| self.set.get(at))
    }

    /// What the field shows beside the query: `3 of 12`, `no match`, or a
    /// count that ends in `+` at the cap.
    pub fn count(&self) -> &str {
        &self.count
    }

    /// Writes the words of [`Search::count`] again: they change when the
    /// matches or the reader's place among them do.
    fn recount(&mut self) {
        use std::fmt::Write as _;
        self.count.clear();
        if self.query.is_empty() {
            return;
        }
        if self.scanning && self.set.is_empty() {
            self.count.push_str("Searching\u{2026}");
            return;
        }
        if self.set.is_empty() {
            self.count.push_str("no match");
            return;
        }
        let mut total = String::new();
        crate::chrome::thousands(self.set.len() as u64, &mut total);
        let plus = if self.set.capped() { "+" } else { "" };
        match self.current {
            Some(at) => {
                let mut number = String::new();
                crate::chrome::thousands(at as u64 + 1, &mut number);
                let _ = write!(self.count, "{number} of {total}{plus}");
            }
            None => {
                let _ = write!(self.count, "{total}{plus}");
            }
        }
    }

    /// Where the reader was when search began.
    pub fn saved(&self) -> Anchor {
        self.saved
    }

    /// Where the keyboard goes when the search closes.
    pub fn back(&self) -> Back {
        self.back
    }

    /// Cmd-F while the search shows: the field takes the keyboard again
    /// with its query selected, so typing replaces it.
    pub fn refocus(&mut self) {
        let end = self.field.text().len();
        self.field.select(0, end);
        self.focus = true;
    }

    /// Asks for keyboard focus in the field in the next frame.
    pub fn take_focus(&mut self) -> bool {
        std::mem::take(&mut self.focus)
    }

    /// Whether the rows changed under the matches (without a replay hold).
    pub fn is_stale(&self) -> bool {
        self.needs_refresh(false)
    }

    /// Whether the changed rows should be scanned now. A held
    /// invalidation becomes ready when the reader no longer holds either
    /// a place or a selected match.
    pub(super) fn needs_refresh(&self, held: bool) -> bool {
        !self.query.is_empty()
            && (self.refresh == Refresh::Ready
                || (self.refresh == Refresh::Held && (!held || self.current.is_none())))
    }

    /// The rows changed, with no replay hold.
    pub fn mark_stale(&mut self) {
        self.mark_replay_stale(false, 0);
    }

    /// The rows changed. Only defer when a match was already selected at
    /// adoption; never defer an earlier ready refresh.
    pub(super) fn mark_replay_stale(&mut self, held: bool, first_changed: usize) {
        self.prefix = self.prefix.min(first_changed);
        if !held || self.current.is_none() {
            self.refresh = Refresh::Ready;
        } else if self.refresh == Refresh::Clean {
            self.refresh = Refresh::Held;
        }
    }

    #[cfg(test)]
    pub(crate) fn test_scan_hooks(
        &mut self,
        before_publish: Arc<dyn Fn(u64) + Send + Sync>,
        finished: Arc<dyn Fn(u64) + Send + Sync>,
    ) {
        self.hook = Some(before_publish);
        self.finished_hook = Some(finished);
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use ev_live::row::model::{BlockKind, Role, TextBlock};
    use ev_live::{Fold, RowBody, RowId};

    use super::*;

    fn rows(texts: &[(u64, &str)]) -> Tree<LiveRow> {
        texts
            .iter()
            .map(|(id, text)| LiveRow {
                id: RowId(*id),
                rev: 1,
                depth: 1,
                fold: Fold::None,
                body: Arc::new(RowBody::Text(TextBlock {
                    role: Role::Answer,
                    kind: BlockKind::Paragraph,
                    indent: 0,
                    blank_lines_before: 0,
                    spans: Arc::from(Vec::new()),
                    text: (*text).into(),
                    journal_seq: None,
                    live: false,
                    interrupted: false,
                    from_voice: false,
                    opens: false,
                    message_offset: 0,
                })),
            })
            .collect()
    }

    fn search() -> Search {
        let waker = Waker::new(Arc::new(AtomicBool::new(false)), Arc::new(|| {}));
        Search::new(waker, Anchor::Tail, Back::Composer)
    }

    /// Waits for the scan that runs and takes its matches.
    fn take(search: &mut Search) {
        let started = Instant::now();
        while !search.ready() {
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "the scan did not finish"
            );
            std::thread::yield_now();
        }
        assert!(search.poll().is_some(), "the newest scan's matches");
    }

    /// What a frame does with a finished scan of a new query: the reader
    /// goes to the first match.
    fn arrive(search: &mut Search) {
        take(search);
        assert!(search.take_jump(), "a new query takes the reader there");
        search.go_to(0);
    }

    /// The row and bytes of the match the reader is on.
    fn selected(search: &Search) -> Option<(u64, Range<u32>)> {
        let found = search.set().get(search.current()?)?;
        Some((found.row, found.range.clone()))
    }

    #[test]
    fn a_query_finished_during_replay_does_not_defer_its_pending_refresh() {
        let mut search = search();
        search.start(rows(&[(1, "needle")]), "needle");
        // The replay arrives before the new query is taken by the UI.
        search.mark_replay_stale(true, 0);
        arrive(&mut search);
        assert_eq!(search.count(), "1 of 1");
        // Even another replay update must not turn a ready refresh into
        // a held one merely because the old worker now selected a match.
        search.mark_replay_stale(true, 0);
        assert!(search.needs_refresh(true));
        search.start(rows(&[(2, "ordinary")]), "needle");
        take(&mut search);
        assert_eq!(search.count(), "no match");
        assert!(!search.needs_refresh(false));
    }

    #[test]
    fn a_lost_selected_match_releases_a_deferred_refresh_during_replay() {
        let mut search = search();
        search.start(rows(&[(10, "needle")]), "needle");
        search.mark_replay_stale(true, 0);
        arrive(&mut search);
        assert!(search.needs_refresh(true));
        // The pending scan sees only the first batch of the reread.
        search.start(rows(&[(1, "ordinary")]), "needle");
        // A second batch arrives before this scan's result is taken.
        search.mark_replay_stale(true, 0);
        assert!(!search.needs_refresh(true));
        take(&mut search);
        assert_eq!(search.count(), "no match");
        assert!(search.needs_refresh(true));
        search.start(rows(&[(2, "needle")]), "needle");
        take(&mut search);
        assert_eq!(search.set().len(), 1);
    }

    #[test]
    fn a_held_refresh_keeps_the_earliest_change_since_the_scan_started() {
        let mut search = search();
        search.start(rows(&[(1, "x"), (2, "x"), (3, "-")]), "x");
        arrive(&mut search);
        search.mark_replay_stale(false, 2);
        search.refresh_rows(rows(&[(1, "x"), (2, "x"), (3, "x")]));
        // Before the UI takes this result, row 2 changes, then 3.
        search.mark_replay_stale(true, 1);
        take(&mut search);
        search.mark_replay_stale(true, 2);
        assert!(!search.needs_refresh(true));
        assert!(search.needs_refresh(false));
        search.refresh_rows(rows(&[(1, "x"), (2, "-"), (3, "-")]));
        take(&mut search);
        assert_eq!(search.scanned(), 3 + 1 + 2);
        assert_eq!(search.count(), "1 of 1");
        assert_eq!(selected(&search), Some((1, 0..1)));
    }

    #[test]
    fn a_refresh_of_the_same_query_keeps_the_selected_match() {
        let mut search = search();
        let before = rows(&[(1, "foo and foo")]);
        search.start(before.clone(), "foo");
        arrive(&mut search);
        search.step(true);
        assert_eq!(selected(&search), Some((1, 8..11)), "the second one");
        // unrelated output arrives and the same query is scanned again
        let mut after = before;
        after.push(LiveRow {
            id: RowId(2),
            rev: 1,
            depth: 1,
            fold: Fold::None,
            body: Arc::new(RowBody::Text(TextBlock {
                role: Role::Answer,
                kind: BlockKind::Paragraph,
                indent: 0,
                blank_lines_before: 0,
                spans: Arc::from(Vec::new()),
                text: "something else".into(),
                journal_seq: None,
                live: false,
                interrupted: false,
                from_voice: false,
                opens: false,
                message_offset: 0,
            })),
        });
        search.start(after, "foo");
        take(&mut search);
        assert!(
            !search.take_jump(),
            "a refresh does not take the reader anywhere"
        );
        assert_eq!(selected(&search), Some((1, 8..11)));
        assert_eq!(search.count(), "2 of 2");
    }

    #[test]
    fn a_match_that_appears_before_the_selected_one_shifts_the_ordinal_not_the_selection() {
        let mut search = search();
        search.start(rows(&[(1, "bar"), (3, "foo")]), "foo");
        arrive(&mut search);
        assert_eq!(selected(&search), Some((3, 0..3)));
        assert_eq!(search.current(), Some(0));
        // a row with a match now sits before it
        search.start(rows(&[(1, "bar"), (2, "a foo"), (3, "foo")]), "foo");
        take(&mut search);
        assert!(!search.take_jump());
        assert_eq!(
            selected(&search),
            Some((3, 0..3)),
            "the same match, found by its row and bytes"
        );
        assert_eq!(search.current(), Some(1), "its number moved");
        assert_eq!(search.count(), "2 of 2");
    }

    #[test]
    fn a_selected_match_that_is_gone_selects_the_nearest_following_without_a_jump() {
        let mut search = search();
        search.start(rows(&[(1, "foo"), (2, "foo"), (3, "foo")]), "foo");
        arrive(&mut search);
        search.step(true);
        assert_eq!(selected(&search), Some((2, 0..3)));
        // the second row no longer has it
        search.start(rows(&[(1, "foo"), (2, "bar"), (3, "foo")]), "foo");
        take(&mut search);
        assert!(!search.take_jump(), "no jump: the view stays where it is");
        assert_eq!(selected(&search), Some((3, 0..3)));
    }

    #[test]
    fn a_changed_query_starts_over_and_jumps() {
        let mut search = search();
        search.start(rows(&[(1, "foo"), (2, "foo bar")]), "foo");
        arrive(&mut search);
        search.step(true);
        search.start(rows(&[(1, "foo"), (2, "foo bar")]), "bar");
        take(&mut search);
        assert!(
            search.take_jump(),
            "a new query takes the reader to its first match"
        );
        assert_eq!(search.current(), None, "nothing is selected until it does");
    }

    #[test]
    fn stepping_before_a_new_query_arrives_does_not_reveal_an_old_match() {
        let mut search = search();
        let snapshot = rows(&[(1, "foo"), (2, "bar")]);
        search.start(snapshot.clone(), "foo");
        arrive(&mut search);

        search.start(snapshot, "bar");
        // the worker cannot install its results until the ui calls poll
        assert!(search.step(true).is_none(), "Enter revealed an old match");
        arrive(&mut search);
        assert_eq!(selected(&search), Some((2, 0..3)));
    }

    #[test]
    fn a_scan_that_was_replaced_cannot_overwrite_the_newest_result() {
        use std::sync::Barrier;
        let (arrived, release) = (Arc::new(Barrier::new(2)), Arc::new(Barrier::new(2)));
        let mut search = search();
        let (a, r) = (Arc::clone(&arrived), Arc::clone(&release));
        // scan A (generation 1) passes its final cancellation check and
        // parks before it publishes; every other scan runs on
        search.hook = Some(Arc::new(move |generation| {
            if generation == 1 {
                a.wait();
                r.wait();
            }
        }));
        let snapshot = rows(&[(1, "foo"), (2, "bar"), (3, "bar")]);
        search.start(snapshot.clone(), "foo");
        arrived.wait();
        // the query changes to B, which finishes and publishes
        search.start(snapshot, "bar");
        let started = Instant::now();
        while search.shared.finished.load(Ordering::SeqCst) < 1 {
            assert!(started.elapsed() < Duration::from_secs(20), "B did not end");
            std::thread::yield_now();
        }
        assert!(search.ready(), "B published");
        // now A goes on and tries to publish
        release.wait();
        while search.shared.finished.load(Ordering::SeqCst) < 2 {
            assert!(started.elapsed() < Duration::from_secs(20), "A did not end");
            std::thread::yield_now();
        }
        assert!(search.poll().is_some(), "B's result is still there");
        assert!(!search.scanning(), "and the search is not left scanning");
        assert_eq!(search.query(), "bar");
        assert_eq!(search.set().len(), 2, "the matches are B's");
        assert_eq!(search.set().get(0).map(|m| m.row), Some(2));
        assert!(!search.needs_refresh(false));
    }

    #[test]
    fn a_step_taken_while_a_refresh_scans_is_kept() {
        let mut search = search();
        search.start(rows(&[(1, "foo foo foo")]), "foo");
        arrive(&mut search);
        search.start(rows(&[(1, "foo foo foo")]), "foo");
        search.step(true);
        take(&mut search);
        assert_eq!(selected(&search), Some((1, 4..7)), "Enter was undone");
    }

    #[test]
    fn a_rows_print_tells_its_matches_and_the_current_one_apart() {
        let found = |starts: &[u32], before: &MatchSet, current| {
            let matches = starts.iter().map(|&start| Match {
                row: 1,
                index: 0,
                range: start..start + 3,
            });
            let set = Arc::new(MatchSet::new(matches.collect(), false, before));
            let print = Found::of(
                &Look {
                    set: Arc::clone(&set),
                    current,
                },
                1,
            )
            .unwrap();
            (set, print.print())
        };
        let (first, print) = found(&[820, 976], &MatchSet::default(), None);
        assert_eq!(found(&[820, 976], &first, None).1, print);
        assert_ne!(found(&[820, 976], &first, Some(0)).1, print);
        // a 32-bit hash of these took them for the first two
        assert_ne!(found(&[629, 699], &first, None).1, print);
    }
}
