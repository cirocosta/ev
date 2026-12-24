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

type PaintIndex = FxHashMap<u64, (Range<u32>, u32)>;

/// The matches of one scan.
#[derive(Debug, Default)]
pub struct MatchSet {
    matches: Vec<Match>,
    /// Each row's matches: the range of `matches` that belongs to it, and
    /// a paint generation, reused only for identical match ranges.
    by_row: Arc<PaintIndex>,
    capped: bool,
    /// Tells two sets apart.
    epoch: u64,
}

// Shared by scan generations and active paint states, so a selected row
// never aliases a new range stamp before the surface's u32 revision wraps.
static EPOCHS: AtomicU64 = AtomicU64::new(1);

fn same_ranges(a: &[Match], b: &[Match]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| a.row == b.row && a.range == b.range)
}

/// Reindex structural changes, keeping an existing generation only for
/// equal ranges. Reuse the old table allocation shape when it still fits.
#[allow(clippy::cast_possible_truncation)] // a scan is bounded by CAP
fn rebuild_paint_index(matches: &[Match], before: Option<&MatchSet>, print: u32) -> PaintIndex {
    let groups = matches.chunk_by(|a, b| a.row == b.row);
    let rows = groups.clone().count();
    // Count rows, not matches: thousands of marks can shrink to one row.
    // Do not clone a large table only to discard almost all of it.
    let reuse =
        before.filter(|old| old.by_row.capacity() <= rows.saturating_mul(4).saturating_add(32));
    let mut by_row = reuse.map_or_else(
        || FxHashMap::with_capacity_and_hasher(rows, rustc_hash::FxBuildHasher),
        |old| (*old.by_row).clone(),
    );
    let old_rows = by_row.len();
    let mut retained = 0;
    let mut at = 0u32;
    for group in groups {
        let row = group[0].row;
        let end = at + group.len() as u32;
        match by_row.entry(row) {
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                retained += 1;
                let (old, old_print) = entry.get_mut();
                let same = before.is_some_and(|before| {
                    same_ranges(group, &before.matches[old.start as usize..old.end as usize])
                });
                *old = at..end;
                if !same {
                    *old_print = print;
                }
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                let old_print = if reuse.is_none() {
                    before.and_then(|before| {
                        let (old, old_print) = before.by_row.get(&row)?;
                        same_ranges(group, &before.matches[old.start as usize..old.end as usize])
                            .then_some(*old_print)
                    })
                } else {
                    None
                };
                entry.insert((at..end, old_print.unwrap_or(print)));
            }
        }
        at = end;
    }
    if retained != old_rows {
        by_row.retain(|row, (range, _)| {
            matches
                .get(range.start as usize)
                .is_some_and(|m| m.row == *row)
        });
    }
    if by_row.capacity() > by_row.len().saturating_mul(4).saturating_add(32) {
        by_row.shrink_to_fit();
    }
    by_row
}

impl MatchSet {
    /// A set of `matches`, which come in row order.
    pub fn new(matches: Vec<Match>, capped: bool) -> Self {
        Self::with_previous(matches, capped, None)
    }

    /// Retains paint generations only for identical ranges. If the matches
    /// are unchanged in row order, even their index can be shared.
    #[allow(clippy::cast_possible_truncation)] // the surface revision is 32 bits
    pub(crate) fn with_previous(matches: Vec<Match>, capped: bool, before: Option<&Self>) -> Self {
        let epoch = EPOCHS.fetch_add(1, Ordering::Relaxed);
        let print = epoch as u32;
        let by_row = if let Some(before) = before
            && same_ranges(&matches, &before.matches)
        {
            Arc::clone(&before.by_row)
        } else if let Some(before) = before
            && matches.len() == before.matches.len()
            && matches
                .iter()
                .zip(&before.matches)
                .all(|(a, b)| a.row == b.row)
        {
            // Same row IDs in the same slots: the lookup ranges are
            // unchanged. Copy the table only when a row's marks differ.
            let mut by_row = (*before.by_row).clone();
            for (a, b) in matches.iter().zip(&before.matches) {
                if a.range != b.range
                    && let Some((_, old_print)) = by_row.get_mut(&a.row)
                {
                    *old_print = print;
                }
            }
            Arc::new(by_row)
        } else {
            Arc::new(rebuild_paint_index(&matches, before, print))
        };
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
        let (start, end) = (range.start as usize, range.end as usize);
        Some((start, &self.matches[start..end]))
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
    set: Arc<MatchSet>,
    current: Option<usize>,
    active_stamp: u32,
}

impl Look {
    #[allow(clippy::cast_possible_truncation)] // the surface revision is 32 bits
    pub fn new(set: Arc<MatchSet>, current: Option<usize>) -> Self {
        let active_stamp = if current.is_some() {
            EPOCHS.fetch_add(1, Ordering::Relaxed) as u32
        } else {
            0
        };
        Self {
            set,
            current,
            active_stamp,
        }
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.set, &other.set)
            && self.current == other.current
            && self.active_stamp == other.active_stamp
    }

    fn active_identity(&self) -> Option<(u64, u32, usize)> {
        let at = self.current?;
        let row = self.set.get(at)?.row;
        let (range, stamp) = self.set.by_row.get(&row)?;
        Some((row, *stamp, at - range.start as usize))
    }

    /// Preserve the selected row's stamp when its ranges and selected
    /// local ordinal are unchanged, even if its global index moved.
    pub(crate) fn preserving_active(mut self, before: Option<&Self>) -> Self {
        if let Some(before) = before
            && self.active_identity() == before.active_identity()
        {
            self.active_stamp = before.active_stamp;
        }
        self
    }
}

/// A row's share of a [`Look`].
#[derive(Clone, Debug)]
pub struct Found {
    set: Arc<MatchSet>,
    first: usize,
    len: usize,
    print: u32,
    current: Option<usize>,
}

impl Found {
    /// The row's matches in `look`, if it has any.
    pub fn of(look: &Look, row: u64) -> Option<Self> {
        let (range, print) = look.set.by_row.get(&row)?;
        let first = range.start as usize;
        let len = range.len();
        let current = look.current.filter(|at| (first..first + len).contains(at));
        Some(Self {
            set: Arc::clone(&look.set),
            first,
            len,
            print: if current.is_some() {
                look.active_stamp
            } else {
                *print
            },
            current,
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

    /// The row's paint stamp. Active states and range updates draw from
    /// the same revision counter, rather than hashing two identities.
    pub fn print(&self) -> u32 {
        self.print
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
    stale: bool,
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
            stale: false,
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
        let refresh = !query.is_empty() && query == self.query;
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.generation += 1;
        self.stale = false;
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
            self.current = None;
            self.recount();
            return;
        }
        self.scanning = true;
        self.recount();
        let (generation, query) = (self.generation, query.to_owned());
        let before = (refresh && !self.set.is_empty()).then(|| Arc::clone(&self.set));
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
                    before.as_deref(),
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
    pub fn step(&mut self, forward: bool) -> Option<&Match> {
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

    /// Whether the snapshot changed under the matches since they were
    /// made.
    pub fn is_stale(&self) -> bool {
        self.stale && !self.query.is_empty()
    }

    /// The snapshot changed: the matches may be out of date.
    pub fn mark_stale(&mut self) {
        self.stale = true;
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
                    continues_paragraph: false,
                    spans: Arc::from(Vec::new()),
                    text: (*text).into(),
                    live: false,
                    interrupted: false,
                    from_voice: false,
                    opens: false,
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
    fn changed_ranges_get_a_new_paint_generation_and_unchanged_ranges_keep_it() {
        let m = |row, index, start| Match {
            row,
            index,
            range: start..start + 3,
        };
        let before = Arc::new(MatchSet::new(
            vec![m(1, 0, 820), m(1, 0, 976), m(2, 1, 7)],
            false,
        ));
        let after = MatchSet::with_previous(
            vec![m(3, 0, 2), m(1, 1, 629), m(1, 1, 699), m(2, 2, 7)],
            false,
            Some(&before),
        );
        let old = Look::new(before, Some(2));
        let new = Look::new(Arc::new(after), Some(3)).preserving_active(Some(&old));
        assert_ne!(
            Found::of(&old, 1).unwrap().print(),
            Found::of(&new, 1).unwrap().print()
        );
        assert_eq!(
            Found::of(&old, 2).unwrap().print(),
            Found::of(&new, 2).unwrap().print()
        );
    }

    #[test]
    fn active_range_generation_and_ordinal_do_not_collide() {
        // The previous XOR of generation * 0x9e3779b1 and ordinal *
        // 0x85ebca6b produced the same stamp for these two active states.
        let marks = |n| {
            (0..n)
                .map(|at| Match {
                    row: 1,
                    index: 0,
                    range: at * 2..at * 2 + 1,
                })
                .collect()
        };
        let mut old = MatchSet::new(marks(5_846), false);
        let mut new = MatchSet::new(marks(5_289), false);
        Arc::make_mut(&mut old.by_row).get_mut(&1).unwrap().1 = 48;
        Arc::make_mut(&mut new.by_row).get_mut(&1).unwrap().1 = 49;
        let old = Look::new(Arc::new(old), Some(5_845));
        let new = Look::new(Arc::new(new), Some(5_288)).preserving_active(Some(&old));
        assert_ne!(
            Found::of(&old, 1).unwrap().print(),
            Found::of(&new, 1).unwrap().print()
        );
        let unchanged = Look::new(Arc::clone(&new.set), new.current).preserving_active(Some(&new));
        assert_eq!(
            Found::of(&new, 1).unwrap().print(),
            Found::of(&unchanged, 1).unwrap().print()
        );
        let next = Look::new(Arc::clone(&new.set), Some(0)).preserving_active(Some(&new));
        assert_ne!(
            Found::of(&new, 1).unwrap().print(),
            Found::of(&next, 1).unwrap().print()
        );
    }

    #[test]
    fn identical_ranges_share_the_lookup_and_same_shape_changes_touch_only_the_changed_row() {
        let m = |row, index, start| Match {
            row,
            index,
            range: start..start + 3,
        };
        let old = MatchSet::new(vec![m(7, 0, 1), m(8, 1, 2)], false);
        let same = MatchSet::with_previous(vec![m(7, 6, 1), m(8, 9, 2)], false, Some(&old));
        assert!(Arc::ptr_eq(&old.by_row, &same.by_row));
        assert_ne!(old.epoch(), same.epoch());
        let changed = MatchSet::with_previous(vec![m(7, 6, 3), m(8, 9, 2)], false, Some(&same));
        assert!(!Arc::ptr_eq(&old.by_row, &changed.by_row));
        assert_ne!(old.by_row[&7].1, changed.by_row[&7].1);
        assert_eq!(old.by_row[&8], changed.by_row[&8]);
    }

    #[test]
    fn mixed_row_removal_insertion_and_reorder_preserve_only_matching_generations() {
        let m = |row, index, start| Match {
            row,
            index,
            range: start..start + 3,
        };
        let old = MatchSet::new(vec![m(7, 0, 1), m(7, 0, 5), m(8, 1, 2), m(9, 2, 3)], false);
        let new =
            MatchSet::with_previous(vec![m(9, 0, 3), m(10, 1, 1), m(7, 2, 5)], false, Some(&old));
        assert!(new.in_row(8).is_none());
        assert_eq!(new.by_row.len(), 3);
        assert_eq!(new.by_row[&9].1, old.by_row[&9].1);
        assert_ne!(new.by_row[&7].1, old.by_row[&7].1);
        assert_eq!(new.in_row(7).unwrap().0, 2);
        assert_eq!(new.in_row(7).unwrap().1, &[m(7, 2, 5)]);
        assert_eq!(new.in_row(9).unwrap().0, 0);
        assert_eq!(new.in_row(10).unwrap().0, 1);
    }

    #[test]
    fn a_large_shrink_keeps_surviving_paint_generations_without_the_old_capacity() {
        let m = |row, index| Match {
            row,
            index,
            range: 0..3,
        };
        let old = MatchSet::new((0..10_000).map(|n| m(u64::from(n), n)).collect(), false);
        let new = MatchSet::with_previous(vec![m(7, 0), m(9, 1)], false, Some(&old));
        assert_eq!(new.by_row.len(), 2);
        assert!(new.by_row.capacity() < 64);
        assert_eq!(new.by_row[&7].1, old.by_row[&7].1);
        assert_eq!(new.by_row[&9].1, old.by_row[&9].1);

        // The match count has not shrunk, even though almost all rows
        // vanished. Preserve the unchanged row and bound the table by rows.
        let mut matches = vec![m(7, 0)];
        matches.extend((0..9_999).map(|n| Match {
            row: 9,
            index: 1,
            range: n * 4..n * 4 + 3,
        }));
        let dense = MatchSet::with_previous(matches, false, Some(&old));
        assert_eq!(dense.len(), old.len());
        assert_eq!(dense.by_row.len(), 2);
        assert!(dense.by_row.capacity() < 64);
        assert_eq!(dense.by_row[&7].1, old.by_row[&7].1);
        assert_ne!(dense.by_row[&9].1, old.by_row[&9].1);
        assert_eq!(dense.in_row(9).unwrap().1.len(), 9_999);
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
                continues_paragraph: false,
                spans: Arc::from(Vec::new()),
                text: "something else".into(),
                live: false,
                interrupted: false,
                from_voice: false,
                opens: false,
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
        assert!(!search.is_stale() || search.query().is_empty());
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
}
