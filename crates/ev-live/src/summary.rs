//! The activity summary of a session: where its time went, which tools
//! it used, which files it touched, its linked sessions and how often
//! each file was read. Ported from the old viewer's `summary.rs`, with
//! its tests.
//!
//! Contract: [`SessionSnap::summary`](crate::SessionSnap) is an
//! `Arc<SessionSummary>` that consecutive snapshots share until the
//! follow computed a new one. The follow computes it on its own task
//! when persisted events were folded, never on the UI thread.
//!
//! How: the leading finished turns never change, so their share is kept
//! (the memo) and only the turns after them are walked again, as the old
//! viewer did. A change of a finished turn that holds a subagent call
//! (a delegation event updates its result) returns the memo to before
//! the first such turn. An open turn counts up to the newest event
//! folded, not to the clock, so the summary is a function of the log.
//!
//! A long open turn would make every event walk the turn again, so the
//! summary is computed again when the events since the last one reach a
//! thirty-second of the work it costs (the open turn's items and the
//! stretches of the bar), when a turn ended, or when the memo was
//! returned. A turn of up to 32 items is summarized at every event; a
//! turn of 20,000 items lags by up to 600 events, and the amortized
//! cost of an event is the same few dozen items.

use std::sync::Arc;

use ev_protocol::{Entry, Item, Time, ToolCallItem, Transcript, Turn};
use rustc_hash::FxHashMap;

use crate::row::{RowId, tool_id, tools, turn_key};
use crate::tree::Tree;

/// A stretch of a turn spent waiting on the model or running tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Model,
    Tools,
}

/// The strongest thing a session did to a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Touch {
    Read,
    Edited,
    Written,
}

impl Touch {
    /// `read`, `edited` or `written`.
    pub fn label(self) -> &'static str {
        match self {
            Touch::Read => "read",
            Touch::Edited => "edited",
            Touch::Written => "written",
        }
    }
}

/// Successful reads of one workspace file, with the latest read's
/// location.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadActivity {
    pub count: usize,
    /// One-based displayed turn number.
    pub turn: usize,
    /// Inclusive lines reported by the latest read, not its requested
    /// range.
    pub lines: Option<(u64, u64)>,
    /// Persisted completion event order, authoritative over wall-clock
    /// time.
    pub seq: u64,
    /// Completion time for presentation and synthetic results.
    pub completed: Time,
}

impl ReadActivity {
    /// These reads, then `later`'s, as adding them one by one counts
    /// them.
    fn then(self, later: Self) -> Self {
        let latest = if (later.seq, later.completed) >= (self.seq, self.completed) {
            later
        } else {
            self
        };
        Self {
            count: self.count + later.count,
            ..latest
        }
    }
}

/// A subagent session the session started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildLink {
    /// The machine, empty for the session's own.
    pub machine: Arc<str>,
    pub id: Arc<str>,
    /// How the call stands: `running`, `done`, `still working`,
    /// `skipped for new input`, `interrupted` or `failed`.
    pub status: Arc<str>,
}

impl ChildLink {
    /// The linked session's key as the directory names it, given the
    /// machine of the session that started it (a link to a session of
    /// the same machine names none).
    pub fn key(&self, own_machine: &Arc<str>) -> crate::SessionKey {
        crate::SessionKey {
            machine: if self.machine.is_empty() {
                Arc::clone(own_machine)
            } else {
                Arc::clone(&self.machine)
            },
            id: Arc::clone(&self.id),
        }
    }
}

/// One call of a tool, as the details panel lists it. It holds only what
/// is free to record when the call is folded: no text is made. The call's
/// line is the `ToolLine::hint` of its row, which a reader asks for
/// ([`Hub::call_rows`](crate::Hub::call_rows)) when the call is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// The id of the call's row in the feed: where a jump goes.
    pub row: RowId,
    /// The call's entry in the transcript and its place in the entry's
    /// items: where the data plane finds the row without a search.
    pub entry: u32,
    pub item: u32,
    /// The call's result says it failed.
    pub failed: bool,
    /// When the call started.
    pub time: Time,
    /// The absolute directory the call itself names (`cwd`), if any.
    pub own: Option<Arc<str>>,
    /// The absolute directory the latest shell call before this one named
    /// (`cwd`), carried across turns. The old panel relativized a call's
    /// path to the first of the session's directory, `own` and `scope`
    /// that holds it; the row's hint is relative to the session's alone.
    pub scope: Option<Arc<str>>,
}

impl Call {
    /// Where the call's row is, for [`Hub::call_rows`](crate::Hub::call_rows).
    pub fn at(&self) -> CallAt {
        CallAt {
            entry: self.entry,
            item: self.item,
            row: self.row,
        }
    }
}

/// Where a call is: its entry and item in the transcript, and its row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallAt {
    pub entry: u32,
    pub item: u32,
    pub row: RowId,
}

/// The calls of one tool in order: those of the finished turns, which a
/// snapshot shares with the next one, then those of the turns still
/// running, which are made again with every summary.
#[derive(Debug, Clone, Default)]
pub struct ToolCalls {
    finished: Arc<Tree<Call>>,
    open: Arc<[Call]>,
}

impl ToolCalls {
    /// How many calls.
    pub fn len(&self) -> usize {
        self.finished.len() + self.open.len()
    }

    /// Whether there is none.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The `index`th call, in O(log n).
    pub fn get(&self, index: usize) -> Option<&Call> {
        match index.checked_sub(self.finished.len()) {
            None => self.finished.get(index),
            Some(at) => self.open.get(at),
        }
    }

    /// The calls from `from` to the end.
    pub fn iter_from(&self, from: usize) -> impl Iterator<Item = &Call> {
        let split = self.finished.len();
        self.finished
            .range(from.min(split)..split)
            .chain(self.open.iter().skip(from.saturating_sub(split)))
    }
}

/// Equal calls: the same finished tree, or the same calls in it.
impl PartialEq for ToolCalls {
    fn eq(&self, other: &Self) -> bool {
        let same = |a: &Arc<Tree<Call>>, b: &Arc<Tree<Call>>| {
            Arc::ptr_eq(a, b) || (a.len() == b.len() && a.iter().eq(b.iter()))
        };
        same(&self.finished, &other.finished)
            && (Arc::ptr_eq(&self.open, &other.open) || self.open == other.open)
    }
}

/// Lines added and removed by a session's file edits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EditTotals {
    pub added: u64,
    pub removed: u64,
}

impl EditTotals {
    fn take(&mut self, added: u64, removed: u64) {
        self.added += added;
        self.removed += removed;
    }

    fn plus(self, other: Self) -> Self {
        Self {
            added: self.added + other.added,
            removed: self.removed + other.removed,
        }
    }

    /// The toolbar's label as the old viewer words it: `+10,-12`, and
    /// `+10,0` when nothing was removed (so `+0,0` with no edits).
    pub fn label(self) -> String {
        if self.removed == 0 {
            format!("+{},0", self.added)
        } else {
            format!("+{},-{}", self.added, self.removed)
        }
    }
}

/// The activity bar: its segments, and the time spent on each kind.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Bar {
    /// At most [`SEGMENTS`] segments: the kind and its share of the whole
    /// (the shares add up to one). Empty when no time was spent.
    pub segments: Vec<(Activity, f32)>,
    pub model_ms: i64,
    pub tools_ms: i64,
}

/// What the activity bar of a long session folds its stretches into.
pub const SEGMENTS: usize = 120;

/// The files a session touched, with the strongest thing done to each.
pub type Files = Arc<[(Arc<str>, Touch)]>;

/// The facts of a session the details panel shows from its turns.
#[derive(Debug, Clone, Default)]
pub struct SessionSummary {
    pub bar: Bar,
    /// Tool names with how often each ran, most used first, then by name.
    pub tools: Arc<[(Arc<str>, u32)]>,
    /// Files in the order first touched, with what happened to them.
    pub files: Files,
    /// Subagent sessions, in the order of their calls.
    pub children: Arc<[ChildLink]>,
    /// Lines added and removed, summed over every file edit of the
    /// session inside its workspace: each successful edit tool call, and
    /// each human save. Repeated edits of one file all count, as in the
    /// old toolbar. A file outside the workspace (a report under `/tmp`)
    /// is not a change to the repository and does not count, where the
    /// old toolbar counted every edit. Children's edits are not included.
    pub edits: EditTotals,
    /// The calls of each tool named in `tools`, in the same order, while
    /// the call index is watched ([`Hub::watch_calls`](crate::Hub::watch_calls));
    /// empty otherwise (see `calls_watched`).
    pub calls: Arc<[(Arc<str>, ToolCalls)]>,
    /// The call index was being kept when this summary was made. When it
    /// is not, `calls` is empty and [`SessionSummary::calls_of`] answers
    /// `None` for every tool: "not watched", not "no calls".
    pub calls_watched: bool,
    /// Successful reads of the finished turns, by path lexically relative
    /// to the workspace, shared with the memo.
    reads: Arc<FxHashMap<Arc<str>, ReadActivity>>,
    /// Those of the turns still running.
    running_reads: Arc<FxHashMap<Arc<str>, ReadActivity>>,
}

impl PartialEq for SessionSummary {
    fn eq(&self, other: &Self) -> bool {
        self.bar == other.bar
            && self.tools == other.tools
            && self.files == other.files
            && self.children == other.children
            && self.edits == other.edits
            && self.calls_watched == other.calls_watched
            && self.calls == other.calls
            && self.reads == other.reads
            && self.running_reads == other.running_reads
    }
}

impl SessionSummary {
    /// The calls of the tool `name`, oldest first. `None` when the call
    /// index is not watched (`calls_watched` is false: ask the hub to
    /// watch it and wait for a summary that says so) and for a tool with
    /// no call.
    pub fn calls_of(&self, name: &str) -> Option<&ToolCalls> {
        self.calls
            .iter()
            .find_map(|(tool, calls)| (**tool == *name).then_some(calls))
    }

    /// The successful reads of the file at `path`, lexical and relative
    /// to the workspace.
    pub fn read(&self, path: &str) -> Option<ReadActivity> {
        match (self.reads.get(path), self.running_reads.get(path)) {
            (Some(finished), Some(running)) => Some(finished.then(*running)),
            (finished, running) => finished.or(running).copied(),
        }
    }

    /// Every file that was read, with its reads, by path.
    pub fn reads(&self) -> Vec<(Arc<str>, ReadActivity)> {
        let mut all: Vec<_> = self
            .reads
            .iter()
            .map(|(path, read)| (Arc::clone(path), *read))
            .collect();
        for (path, running) in &*self.running_reads {
            match all.iter_mut().find(|(known, _)| known == path) {
                Some((_, read)) => *read = read.then(*running),
                None => all.push((Arc::clone(path), *running)),
            }
        }
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    }
}

/// What the turns added up to.
#[derive(Clone, Default)]
struct Acc {
    /// Consecutive stretches of all turns; time between turns is left out.
    line: Timeline,
    /// Tool names in the order first used.
    tools: Vec<(Arc<str>, u32)>,
    files: Vec<(Arc<str>, Touch)>,
    file_at: FxHashMap<Arc<str>, usize>,
    children: Vec<ChildLink>,
    edits: EditTotals,
    /// The calls of each tool, shared with the summaries published from
    /// it until the next call joins them.
    /// One list for each of `tools`, in its order: the finished turns'
    /// share their nodes with the summaries, and are all the memo keeps.
    calls: Vec<Arc<Tree<Call>>>,
    /// The same for the turns still running, which a summary makes again:
    /// a plain list, cheaper to fill than a tree.
    tail: Vec<Vec<Call>>,
    /// This adds the turns still running: their calls go to `tail`.
    running: bool,
    /// Calls recorded into this accumulator.
    recorded: u64,
    /// The directory the latest shell call named, carried across turns;
    /// none until one did.
    scope: Option<Arc<str>>,
}

/// What is kept of the leading finished turns, which never change.
#[derive(Clone, Default)]
struct Finished {
    /// Finished turns summed.
    turns: usize,
    /// Where the walk goes on: past the finished turns and past the notes
    /// walked after them.
    cursor: usize,
    /// Where the notes after the last finished turn start, and their
    /// edits: kept apart, as a note there can change in place (a revised
    /// room utterance) or be dropped (a legacy voice end).
    notes_from: usize,
    notes: EditTotals,
    /// The notes' edits before some of their entries, one every
    /// [`NOTE_STRIDE`]: a change among the notes walks again from the
    /// checkpoint before it, not from the last finished turn.
    checkpoints: Vec<(usize, EditTotals)>,
    acc: Acc,
    reads: Arc<FxHashMap<Arc<str>, ReadActivity>>,
    /// The published lists, kept while the turns added nothing to them.
    files: Option<Files>,
    children: Option<Arc<[ChildLink]>>,
}

impl Finished {
    /// Takes the finished turn at entry `at`, whose sums are added: the
    /// notes before it are behind a finished turn now, and the published
    /// lists are made again.
    fn close_turn(&mut self, at: usize) {
        self.acc.edits = self.acc.edits.plus(std::mem::take(&mut self.notes));
        self.checkpoints.clear();
        self.files = None;
        self.children = None;
        self.turns += 1;
        self.cursor = at + 1;
        self.notes_from = at + 1;
    }

    /// Moves the cursor past the note at entry `at`, keeping a checkpoint
    /// of the notes' edits a stride past the last one.
    fn pass_note(&mut self, at: usize) {
        self.cursor = at + 1;
        let last = self.checkpoints.last().map_or(self.notes_from, |c| c.0);
        if self.cursor - last >= NOTE_STRIDE {
            self.checkpoints.push((self.cursor, self.notes));
        }
    }

    /// Walks the notes again from the checkpoint at or before entry `at`,
    /// which changed.
    fn rewind_notes(&mut self, at: usize) {
        let keep = self.checkpoints.partition_point(|&(from, _)| from <= at);
        self.checkpoints.truncate(keep);
        (self.cursor, self.notes) = self
            .checkpoints
            .last()
            .copied()
            .unwrap_or((self.notes_from, EditTotals::default()));
    }
}

/// Entries between two checkpoints of the notes after the last finished
/// turn: what a change among them walks again at most.
const NOTE_STRIDE: usize = 32;

/// The follow's keeper of the summary: the memo, and when the summary
/// was last computed.
#[derive(Default)]
pub(crate) struct Summarizer {
    memo: Finished,
    /// The memo before the first finished turn with a subagent call,
    /// whose turns a delegation may change.
    before_subagents: Option<Box<Finished>>,
    /// Entries walked, for tests that count rescans.
    #[cfg(test)]
    walked: usize,
    /// Persisted events folded when the summary was last computed, and
    /// the work it cost.
    computed_at: u64,
    work: usize,
    /// Turns started and whether one was open then.
    computed_turns: usize,
    computed_running: bool,
    shown: Arc<SessionSummary>,
    /// Calls are recorded: someone watches the call index.
    watching: bool,
    /// The next summary is made at once (the watch changed).
    forced: bool,
    /// Calls recorded so far, for tests: it does not move while no one
    /// watches.
    recorded: u64,
}

/// What an unwatched summary holds, made once for the process.
static NO_CALLS: std::sync::LazyLock<CallLists> = std::sync::LazyLock::new(|| Arc::from([]));

/// The calls of each tool, in the order of `SessionSummary::tools`.
type CallLists = Arc<[(Arc<str>, ToolCalls)]>;

impl Summarizer {
    pub(crate) fn reset(&mut self) {
        let (watching, recorded) = (self.watching, self.recorded);
        *self = Self {
            watching,
            recorded,
            ..Self::default()
        };
    }

    /// Starts or stops keeping the calls. Starting builds them from the
    /// transcript in the next summary, in one pass over it (the memo of
    /// the finished turns is made again, with the calls); stopping drops
    /// them from the memo, and the next summary holds none.
    pub(crate) fn watch(&mut self, on: bool) {
        if self.watching == on {
            return;
        }
        self.watching = on;
        self.forced = true;
        if on {
            self.memo = Finished::default();
            self.before_subagents = None;
        } else {
            for memo in std::iter::once(&mut self.memo).chain(self.before_subagents.as_deref_mut())
            {
                memo.acc.calls = Vec::new();
                memo.acc.scope = None;
            }
        }
    }

    /// How many calls were recorded, for tests.
    pub(crate) fn recorded(&self) -> u64 {
        self.recorded
    }

    /// Entries walked so far, for tests that count rescans.
    #[cfg(test)]
    pub(crate) fn walked(&self) -> usize {
        self.walked
    }

    /// The summary of `t`: the last one while it is not time for a new
    /// one. `events` counts the persisted events folded; `touched` is
    /// the lowest entry the fold changed since the last call.
    pub(crate) fn current(
        &mut self,
        t: &Transcript,
        events: u64,
        running: bool,
        now: Time,
        touched: Option<usize>,
    ) -> Arc<SessionSummary> {
        let fresh = events != self.computed_at;
        let mut due = fresh && (events - self.computed_at).saturating_mul(32) >= self.work as u64;
        if touched == Some(usize::MAX) || t.turn_count() < self.memo.turns {
            self.memo = Finished::default();
            self.before_subagents = None;
            due = true;
        } else if let Some(at) = touched.filter(|at| *at < self.memo.cursor)
            && matches!(t.entries.get(at), Some(Entry::Turn(turn)) if has_subagent(turn))
            && let Some(before) = &self.before_subagents
        {
            self.memo = (**before).clone();
            due = true;
        } else if let Some(at) = touched.filter(|at| *at < self.memo.cursor) {
            // a change among the notes, or one in a finished turn (which
            // never changes its sums) that hides a later change among them:
            // the notes from the checkpoint before it are walked again
            self.memo.rewind_notes(at);
            due = true;
        }
        // a turn that started or ended is worth a new summary at once.
        due |= std::mem::take(&mut self.forced);
        due |= fresh && (t.turn_count(), running) != (self.computed_turns, self.computed_running);
        if !due {
            return Arc::clone(&self.shown);
        }
        #[cfg(test)]
        {
            self.walked += t.entries.len().saturating_sub(self.memo.cursor);
        }
        let summary = self.summarize(t, now);
        self.computed_at = events;
        self.computed_turns = t.turn_count();
        self.computed_running = running;
        let summary = reuse(&self.shown, summary);
        self.shown = Arc::clone(&summary);
        summary
    }

    fn summarize(&mut self, t: &Transcript, now: Time) -> SessionSummary {
        let cwd = &t.state.session.cwd;
        let mut busy = Vec::new();
        let mut open = Acc {
            running: true,
            ..Acc::default()
        };
        let recorded_before = self.memo.acc.recorded;
        let mut running_reads = Arc::default();
        let mut items = 0;
        let mut finishing = true;
        let mut number = self.memo.turns;
        // saves after the finished turns are kept as walked, and the cursor
        // passes them: a long run of saves is walked once
        for (at, entry) in t.entries.iter().enumerate().skip(self.memo.cursor) {
            if let Entry::Note(ev_protocol::Note::FileEdit { edit, .. }) = entry
                && in_workspace(&edit.edit.path, cwd)
            {
                let sink = if finishing {
                    &mut self.memo.notes
                } else {
                    &mut open.edits
                };
                sink.take(edit.edit.added, edit.edit.removed);
            }
            let Entry::Turn(turn) = entry else {
                if finishing {
                    self.memo.pass_note(at);
                }
                continue;
            };
            number += 1;
            if finishing && turn.end.is_some() {
                if self.before_subagents.is_none() && has_subagent(turn) {
                    self.before_subagents = Some(Box::new(self.memo.clone()));
                }
                let memo = &mut self.memo;
                add(
                    &mut memo.acc,
                    &mut memo.reads,
                    turn,
                    number,
                    cwd,
                    now,
                    &mut busy,
                );
                if self.watching {
                    record_turn(&mut memo.acc, turn, at);
                }
                memo.close_turn(at);
                continue;
            }
            if finishing && self.watching {
                // the turns still running go on from the scope the
                // finished ones left
                open.scope.clone_from(&self.memo.acc.scope);
            }
            finishing = false;
            items += turn.items.len();
            add(
                &mut open,
                &mut running_reads,
                turn,
                number,
                cwd,
                now,
                &mut busy,
            );
            if self.watching {
                record_turn(&mut open, turn, at);
            }
        }
        self.work = items + self.memo.acc.line.len() + open.line.len();
        let memo = &mut self.memo;
        let files = published_files(memo, &open);
        self.recorded += memo.acc.recorded - recorded_before + open.recorded;
        let children = published_children(memo, &open);
        let tools = ranked(&memo.acc.tools, &open.tools);
        let calls = if self.watching {
            published_calls(&tools, &memo.acc, &mut open)
        } else {
            Arc::clone(&NO_CALLS)
        };
        let parts = [&memo.acc.line, &open.line];
        let (model_ms, tools_ms) = (
            parts[0].model_ms() + parts[1].model_ms(),
            parts[0].tools_ms() + parts[1].tools_ms(),
        );
        SessionSummary {
            bar: Bar {
                segments: segments(parts, SEGMENTS),
                model_ms,
                tools_ms,
            },
            tools: tools.into(),
            files,
            children,
            edits: memo.acc.edits.plus(memo.notes).plus(open.edits),
            calls,
            calls_watched: self.watching,
            reads: Arc::clone(&memo.reads),
            running_reads,
        }
    }
}

fn share<T: PartialEq>(new: &mut Arc<[T]>, old: &Arc<[T]>) {
    if !Arc::ptr_eq(new, old) && **new == **old {
        *new = Arc::clone(old);
    }
}

/// `now` when nothing but its sharing changed.
fn reuse(prev: &Arc<SessionSummary>, now: SessionSummary) -> Arc<SessionSummary> {
    if **prev == now {
        return Arc::clone(prev);
    }
    // the lists the memo did not change keep their storage.
    let mut now = now;
    share(&mut now.tools, &prev.tools);
    share(&mut now.files, &prev.files);
    share(&mut now.children, &prev.children);
    share(&mut now.calls, &prev.calls);
    if *now.running_reads == *prev.running_reads {
        now.running_reads = Arc::clone(&prev.running_reads);
    }
    Arc::new(now)
}

/// The summary of `t` from scratch, counting an open turn up to `now`.
/// A follow keeps a memo instead; this is what that must equal.
pub fn summarize(t: &Transcript, now: Time) -> SessionSummary {
    Summarizer::default().summarize(t, now)
}

/// [`summarize`] with the call index kept, as a watched follow's summary
/// is: the one build a watch makes.
pub fn summarize_watched(t: &Transcript, now: Time) -> SessionSummary {
    let mut summarizer = Summarizer::default();
    summarizer.watch(true);
    summarizer.summarize(t, now)
}

/// The stretches of time, in order, with the totals up to the end of
/// each, so that the time of either kind before any point is a search,
/// not a walk.
#[derive(Clone, Default)]
struct Timeline {
    stretches: Vec<Stretch>,
}

#[derive(Clone, Copy)]
struct Stretch {
    activity: Activity,
    /// Total milliseconds from the timeline's start to this stretch's end.
    end_ms: i64,
    /// The tools' share of `end_ms`.
    tools_ms: i64,
}

impl Timeline {
    fn len(&self) -> usize {
        self.stretches.len()
    }

    fn total_ms(&self) -> i64 {
        self.stretches.last().map_or(0, |s| s.end_ms)
    }

    fn tools_ms(&self) -> i64 {
        self.stretches.last().map_or(0, |s| s.tools_ms)
    }

    fn model_ms(&self) -> i64 {
        self.total_ms() - self.tools_ms()
    }

    /// Adds a stretch, joined to the last when of its kind.
    fn push(&mut self, activity: Activity, ms: i64) {
        let previous = self.stretches.last_mut();
        let (end_ms, tools_ms) = previous.as_ref().map_or((0, 0), |s| (s.end_ms, s.tools_ms));
        let next = Stretch {
            activity,
            end_ms: end_ms + ms,
            tools_ms: tools_ms + if activity == Activity::Tools { ms } else { 0 },
        };
        if let Some(last) = previous
            && last.activity == activity
        {
            *last = next;
        } else {
            self.stretches.push(next);
        }
    }

    /// The milliseconds of tools in the first `at` milliseconds.
    #[allow(clippy::cast_precision_loss)] // times of a bar need no precision
    fn tools_before(&self, at: f64) -> f64 {
        let whole = self.stretches.partition_point(|s| s.end_ms as f64 <= at);
        let (start, tools) = whole.checked_sub(1).map_or((0, 0), |before| {
            let previous = &self.stretches[before];
            (previous.end_ms, previous.tools_ms)
        });
        let partial = match self.stretches.get(whole) {
            Some(Stretch {
                activity: Activity::Tools,
                ..
            }) => at - start as f64,
            _ => 0.0,
        };
        tools as f64 + partial
    }
}

/// The time of tools in the first `at` milliseconds of two timelines
/// that follow one another.
#[allow(clippy::cast_precision_loss)] // times of a bar need no precision
fn tools_before(parts: [&Timeline; 2], at: f64) -> f64 {
    let first = parts[0].total_ms() as f64;
    if at <= first {
        parts[0].tools_before(at)
    } else {
        parts[0].tools_ms() as f64 + parts[1].tools_before(at - first)
    }
}

/// The whole time folded into at most `n` equal slices, each the kind
/// that took most of it, with neighbors of one kind joined: shares of
/// the bar that add up to one. Each slice is read off the totals by
/// search, so the cost is `n` searches, not the number of stretches.
#[allow(clippy::cast_precision_loss)] // shares of a bar need no precision
fn segments(parts: [&Timeline; 2], n: usize) -> Vec<(Activity, f32)> {
    let total = parts[0].total_ms() + parts[1].total_ms();
    if total <= 0 || n == 0 {
        return Vec::new();
    }
    let slice = total as f64 / n as f64;
    let share = 1.0 / n as f32;
    let mut out: Vec<(Activity, f32)> = Vec::new();
    let mut before = 0.0;
    for k in 1..=n {
        // the last slice ends at the total, whatever the rounding.
        let edge = if k == n {
            total as f64
        } else {
            slice * k as f64
        };
        let upto = tools_before(parts, edge);
        let tools = upto - before;
        before = upto;
        let kind = if tools > slice - tools {
            Activity::Tools
        } else {
            Activity::Model
        };
        match out.last_mut() {
            Some((last, part)) if *last == kind => *part += share,
            _ => out.push((kind, share)),
        }
    }
    out
}

/// Adds one turn to `acc`.
fn add(
    acc: &mut Acc,
    reads: &mut Arc<FxHashMap<Arc<str>, ReadActivity>>,
    turn: &Turn,
    number: usize,
    cwd: &str,
    now: Time,
    busy: &mut Vec<(Time, Time)>,
) {
    let end = turn.end.as_ref().map_or(now, |(time, _)| *time);
    busy.clear();
    for item in &turn.items {
        if let Item::Note(ev_protocol::Note::FileEdit { edit, .. }) = item
            && in_workspace(&edit.edit.path, cwd)
        {
            acc.edits.take(edit.edit.added, edit.edit.removed);
        }
        let Item::Tool(tool) = item else { continue };
        let finished = tool.result.as_ref().map_or(end, |r| r.time);
        busy.push((tool.time, finished.min(end)));
        count(&mut acc.tools, &tool.call.name, 1);
        touch(acc, &tool.call);
        if let Some((added, removed)) = tool_edit(tool, cwd) {
            acc.edits.take(added, removed);
        }
        add_read(reads, tool, number, cwd);
        if let Some(child) = &tool.child {
            acc.children.push(ChildLink {
                machine: child.machine.as_str().into(),
                id: child.session.as_str().into(),
                status: child_status(tool).into(),
            });
        }
    }
    stretches(&mut acc.line, turn.start, end, busy);
}

/// The files of the memo and of the turns still running.
fn published_files(memo: &mut Finished, open: &Acc) -> Files {
    // Each path occurs once in open.files. Appended paths therefore
    // never need a second lookup, and the finished index stays valid.
    let mut changed = None;
    for (path, kind) in &open.files {
        let at = memo.acc.file_at.get(path).copied();
        if at.is_some_and(|i| memo.acc.files[i].1 >= *kind) {
            continue;
        }
        let files = changed.get_or_insert_with(|| {
            let mut files = Vec::with_capacity(memo.acc.files.len() + open.files.len());
            files.extend_from_slice(&memo.acc.files);
            files
        });
        if let Some(i) = at {
            files[i].1 = *kind;
        } else {
            files.push((Arc::clone(path), *kind));
        }
    }
    if let Some(files) = changed {
        files.into()
    } else {
        Arc::clone(
            memo.files
                .get_or_insert_with(|| memo.acc.files.as_slice().into()),
        )
    }
}

/// The subagent links of the memo and of the turns still running.
fn published_children(memo: &mut Finished, open: &Acc) -> Arc<[ChildLink]> {
    if open.children.is_empty() {
        Arc::clone(
            memo.children
                .get_or_insert_with(|| memo.acc.children.as_slice().into()),
        )
    } else {
        memo.acc
            .children
            .iter()
            .chain(&open.children)
            .cloned()
            .collect()
    }
}

/// The calls of each of `tools`: those the memo keeps, shared, and
/// those of the turns still running.
fn published_calls(
    tools: &[(Arc<str>, u32)],
    memo: &Acc,
    open: &mut Acc,
) -> Arc<[(Arc<str>, ToolCalls)]> {
    tools
        .iter()
        .map(|(name, _)| {
            let place = |from: &Acc| from.tools.iter().position(|(tool, _)| tool == name);
            let calls = ToolCalls {
                finished: place(memo)
                    .and_then(|at| memo.calls.get(at))
                    .cloned()
                    .unwrap_or_default(),
                // Each ranked tool appears once. Move its calls into
                // the snapshot without keeping the buffer's spare capacity.
                open: place(open)
                    .and_then(|at| open.tail.get_mut(at))
                    .map(|calls| std::mem::take(calls).into())
                    .unwrap_or_default(),
            };
            (Arc::clone(name), calls)
        })
        .collect()
}

/// Records the calls of `turn`, the entry `entry` of the transcript, into
/// `acc`, in order. It is a walk of its own, made only while the call
/// index is watched, so that the walk of an unwatched session is exactly
/// what it was before the index.
fn record_turn(acc: &mut Acc, turn: &Turn, entry: usize) {
    let key = turn_key(&turn.id, entry);
    for (at, item) in turn.items.iter().enumerate() {
        if let Item::Tool(tool) = item {
            add_call(acc, tool, (key, entry, at));
        }
    }
}

/// Adds the call of `tool`, the `item`th of entry `entry` whose turn has
/// the key `key`, to `acc`'s list for its tool. A shell call that names an
/// absolute directory scopes the calls from it on, as the old panel did:
/// the scope is recorded as it stood, and no text is made.
#[inline(never)] // keeps the walk of an unwatched session as it was
fn add_call(acc: &mut Acc, tool: &ToolCallItem, (key, entry, item): (u64, usize, usize)) {
    let place = acc
        .tools
        .iter()
        .position(|(n, _)| **n == *tool.call.name)
        .unwrap_or_default();
    let arg = |name: &str| {
        tool.call
            .arguments
            .get(name)
            .and_then(serde_json::Value::as_str)
    };
    // only the tools whose line holds a path, and the shell, read `cwd`
    let own = matches!(
        tool.call.name.as_str(),
        "shell" | "read_file" | "edit_file" | "write_file" | "grep_files" | "glob_files"
    )
    .then(|| arg("cwd").filter(|dir| dir.starts_with('/')))
    .flatten();
    if let Some(dir) = own
        && tool.call.name == "shell"
        && arg("action").is_none_or(|action| action.is_empty() || action == "run")
    {
        acc.scope = Some(dir.into());
    }
    let call = Call {
        row: tool_id(key, &tool.call.id),
        entry: u32::try_from(entry).unwrap_or(u32::MAX),
        item: u32::try_from(item).unwrap_or(u32::MAX),
        failed: tool.result.as_ref().is_some_and(|r| r.failed),
        time: tool.time,
        own: own.map(Arc::from),
        scope: acc.scope.clone(),
    };
    acc.recorded += 1;
    if acc.running {
        if acc.tail.len() <= place {
            acc.tail.resize_with(place + 1, Vec::new);
        }
        acc.tail[place].push(call);
    } else {
        if acc.calls.len() <= place {
            acc.calls.resize_with(place + 1, Default::default);
        }
        Arc::make_mut(&mut acc.calls[place]).push(call);
    }
}

/// The tools of the memo and of the open turns, most used first.
fn ranked(memo: &[(Arc<str>, u32)], open: &[(Arc<str>, u32)]) -> Vec<(Arc<str>, u32)> {
    let mut tools = memo.to_vec();
    for (name, n) in open {
        count(&mut tools, name, *n);
    }
    tools.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    tools
}

/// Whether `path` is in the workspace `cwd`, which an unknown workspace
/// (no `cwd`) cannot say: then every file counts.
fn in_workspace(path: &str, cwd: &str) -> bool {
    cwd.is_empty() || path.is_empty() || relative(path, cwd).is_some()
}

/// The lines a successful edit tool call added and removed, when its
/// file is in the workspace `cwd`.
fn tool_edit(tool: &ToolCallItem, cwd: &str) -> Option<(u64, u64)> {
    let result = tool.result.as_ref()?;
    if result.failed || result.interrupted || result.skipped {
        return None;
    }
    let edit = result.facts.as_ref()?.edit.as_ref()?;
    in_workspace(&edit.path, cwd).then_some((edit.added, edit.removed))
}

/// How a subagent call stands, as the old viewer's tool status says it.
fn child_status(tool: &ToolCallItem) -> &'static str {
    use crate::row::ToolState;
    match tools::state(&tool.call, tool.result.as_ref()).0 {
        ToolState::Running => "running",
        ToolState::Done => "done",
        ToolState::Background => "still working",
        ToolState::Skipped => "skipped for new input",
        ToolState::Interrupted => "interrupted",
        ToolState::Failed => "failed",
    }
}

/// Whether a child's change can alter `turn`: it holds a subagent call.
fn has_subagent(turn: &Turn) -> bool {
    turn.items.iter().any(|item| {
        matches!(item, Item::Tool(tool) if tool.child.is_some() || tool.call.name == "subagent")
    })
}

fn count(tools: &mut Vec<(Arc<str>, u32)>, name: &str, by: u32) {
    match tools.iter_mut().find(|(n, _)| **n == *name) {
        Some((_, n)) => *n += by,
        None => tools.push((name.into(), by)),
    }
}

fn touch(acc: &mut Acc, call: &ev_protocol::ToolCall) {
    let kind = match call.name.as_str() {
        "read_file" => Touch::Read,
        "edit_file" => Touch::Edited,
        "write_file" => Touch::Written,
        _ => return,
    };
    let Some(path) = call
        .arguments
        .get("path")
        .and_then(serde_json::Value::as_str)
    else {
        return;
    };
    if let Some(&i) = acc.file_at.get(path) {
        acc.files[i].1 = acc.files[i].1.max(kind);
    } else {
        let path: Arc<str> = path.into();
        acc.file_at.insert(Arc::clone(&path), acc.files.len());
        acc.files.push((path, kind));
    }
}

/// Splits a turn into model and tool stretches, merging tool calls that
/// overlap, such as parallel subagents.
fn stretches(out: &mut Timeline, start: Time, end: Time, busy: &mut [(Time, Time)]) {
    busy.sort_unstable();
    let mut push = |activity: Activity, from: Time, to: Time| {
        let ms = (to - from).num_milliseconds();
        if ms > 0 {
            out.push(activity, ms);
        }
    };
    let mut cursor = start;
    for &(from, to) in busy.iter() {
        if to <= cursor {
            continue;
        }
        let from = from.max(cursor);
        push(Activity::Model, cursor, from);
        push(Activity::Tools, from, to);
        cursor = to;
    }
    push(Activity::Model, cursor, end);
}

fn add_read(
    reads: &mut Arc<FxHashMap<Arc<str>, ReadActivity>>,
    tool: &ToolCallItem,
    turn: usize,
    cwd: &str,
) {
    if tool.call.name != "read_file" {
        return;
    }
    let Some(result) = tool.result.as_ref() else {
        return;
    };
    if result.failed || result.interrupted || result.skipped {
        return;
    }
    let read = result.facts.as_ref().and_then(|facts| facts.read.as_ref());
    let path = read
        .map(|read| read.path.as_str())
        .filter(|path| !path.is_empty())
        .or_else(|| tool.call.arguments.get("path")?.as_str());
    let Some(path) = path.and_then(|path| relative(path, cwd)) else {
        return;
    };
    let lines = read
        .filter(|read| read.start > 0 && read.end >= read.start)
        .map(|read| (read.start, read.end));
    // keep older summaries sharing this map until a read actually changes it.
    let activity = Arc::make_mut(reads)
        .entry(path.into())
        .or_insert(ReadActivity {
            count: 0,
            turn,
            lines,
            seq: result.seq,
            completed: result.time,
        });
    activity.count += 1;
    if (result.seq, result.time) >= (activity.seq, activity.completed) {
        activity.seq = result.seq;
        activity.turn = turn;
        activity.lines = lines;
        activity.completed = result.time;
    }
}

/// `path` lexically relative to the workspace `cwd`, with no `.` or `..`
/// part, or `None` when it leaves the workspace. Sessions can run on
/// another machine, so this never consults the filesystem.
fn relative(path: &str, cwd: &str) -> Option<String> {
    fn parts(path: &str) -> impl Iterator<Item = &str> {
        path.split('/').filter(|part| !matches!(*part, "" | "."))
    }
    // a symlink before `..` changes resolution; remote identity is unknown.
    let parent = |path| parts(path).any(|part| part == "..");
    if parent(path) {
        return None;
    }
    let mut rest = parts(path);
    if path.starts_with('/') {
        if !cwd.starts_with('/') || parent(cwd) {
            return None;
        }
        for part in parts(cwd) {
            if rest.next() != Some(part) {
                return None;
            }
        }
    }
    let mut out = String::with_capacity(path.len());
    for part in rest {
        if !out.is_empty() {
            out.push('/');
        }
        out.push_str(part);
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::{Event, Facts, ToolCall, ToolResult};
    use serde_json::json;

    fn fixture(name: &str) -> Vec<Event> {
        let path = format!(
            "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn transcript(name: &str) -> Transcript {
        Transcript::from_events(&fixture(name))
    }

    fn now() -> Time {
        chrono::DateTime::parse_from_rfc3339("2030-01-01T00:00:00Z").unwrap()
    }

    /// A summarizer that is always due, with a transcript that tells it
    /// what each event touched.
    struct Follow {
        t: Transcript,
        z: Summarizer,
        events: u64,
    }

    impl Follow {
        fn new() -> Self {
            let mut t = Transcript::default();
            t.track_changes(true);
            Self {
                t,
                z: Summarizer::default(),
                events: 0,
            }
        }

        fn push(&mut self, e: &Event) -> Arc<SessionSummary> {
            self.push_all(std::slice::from_ref(e))
        }

        /// Folds `events` as one batch, then takes one summary: the lowest
        /// entry the batch touched is all the summarizer hears.
        fn push_all(&mut self, events: &[Event]) -> Arc<SessionSummary> {
            for e in events {
                self.t.push(e);
                self.events += 1;
            }
            let mut touched = Vec::new();
            self.t.take_touched(&mut touched);
            // as the folder does: only what can change a total
            let lowest = self.t.take_summary_touch();
            let running = matches!(
                self.t.entries.last(),
                Some(Entry::Turn(turn)) if turn.end.is_none()
            );
            self.z.work = 0;
            self.z.current(&self.t, self.events, running, now(), lowest)
        }
    }

    #[test]
    fn splits_time_between_model_and_tools() {
        let t = transcript("subagent");
        let mut z = Summarizer::default();
        let s = z.summarize(&t, now());
        let kinds: Vec<_> = z
            .memo
            .acc
            .line
            .stretches
            .iter()
            .map(|s| s.activity)
            .collect();
        assert_eq!(
            kinds,
            [
                Activity::Model,
                Activity::Tools,
                Activity::Model,
                Activity::Tools,
                Activity::Model
            ]
        );
        let total = s.bar.model_ms + s.bar.tools_ms;
        assert!((12_000..13_000).contains(&total), "total {total}");
        let tools: Vec<_> = s.tools.iter().map(|(n, c)| (&**n, *c)).collect();
        assert_eq!(tools, [("machines", 1), ("subagent", 1)]);
        let children: Vec<_> = s
            .children
            .iter()
            .map(|c| (&*c.machine, &*c.id, &*c.status))
            .collect();
        assert_eq!(
            children,
            [("xps", "5d78c9487205e9d3a984ef650fa028ed", "done")]
        );
    }

    #[test]
    fn a_memo_summarizes_what_a_fresh_summary_does() {
        for name in ["multiturn", "subagent", "approval", "edge"] {
            let mut follow = Follow::new();
            for e in fixture(name) {
                let got = follow.push(&e);
                assert_eq!(
                    *got,
                    summarize(&follow.t, now()),
                    "{name} after event {}",
                    e.seq
                );
            }
        }
    }

    #[test]
    fn a_turn_where_a_dropped_note_was_is_summarized() {
        let event = |seq: u64, kind: &str, body: serde_json::Value| -> Event {
            let mut line = json!({"seq": seq, "time": "2026-10-18T10:00:00Z", "type": kind});
            line[kind.replace('.', "_")] = body;
            serde_json::from_value(line).unwrap()
        };
        let save = |seq| {
            event(
                seq,
                "file.edit",
                json!({"client": "ev-desk-1", "edit": {"path": "/w/a.rs", "added": 2, "removed": 1,
                    "before_hash": "a".repeat(16), "after_hash": "b".repeat(16)}}),
            )
        };
        let events = [
            event(1, "session", json!({"id": "s", "cwd": "/w"})),
            event(2, "turn.start", json!({"id": "t1"})),
            event(3, "message", json!({"role": "user", "text": "go"})),
            event(4, "turn.end", json!({"id": "t1", "status": "done"})),
            save(5),
            // a legacy voice end, then a start that drops it: the next turn
            // takes the dropped note's place
            event(6, "voice", json!({"action": "end", "by": "me"})),
            event(7, "voice", json!({"action": "start", "by": "me"})),
            event(8, "turn.start", json!({"id": "t2"})),
            event(9, "message", json!({"role": "user", "text": "again"})),
            event(
                10,
                "message",
                json!({"role": "assistant", "tool_calls": [{"id": "c1", "name": "shell", "arguments": {"command": "ls"}}]}),
            ),
            event(
                11,
                "message",
                json!({"role": "tool", "tool_call_id": "c1", "text": "ok"}),
            ),
            event(12, "turn.end", json!({"id": "t2", "status": "done"})),
            save(13),
        ];
        let mut follow = Follow::new();
        for e in &events {
            let got = follow.push(e);
            assert_eq!(*got, summarize(&follow.t, now()), "after event {}", e.seq);
        }
    }

    #[test]
    fn a_revised_utterance_before_a_save_counts_the_save_once() {
        let event = |seq: u64, kind: &str, body: serde_json::Value| -> Event {
            let mut line = json!({"seq": seq, "time": "2026-10-18T10:00:00Z", "type": kind});
            line[kind.replace('.', "_")] = body;
            serde_json::from_value(line).unwrap()
        };
        let utterance = |seq, text: &str| {
            event(
                seq,
                "voice",
                json!({"action": "utterance", "room": "r", "generation": 1,
                    "utterance_id": "1", "role": "user", "text": text}),
            )
        };
        let events = [
            event(1, "session", json!({"id": "s", "cwd": "/w"})),
            event(2, "turn.start", json!({"id": "t1"})),
            event(3, "message", json!({"role": "user", "text": "go"})),
            event(4, "turn.end", json!({"id": "t1", "status": "done"})),
            utterance(5, "yeah"),
            event(
                6,
                "file.edit",
                json!({"client": "ev-desk-1", "edit": {"path": "/w/a.rs", "added": 2, "removed": 1,
                    "before_hash": "a".repeat(16), "after_hash": "b".repeat(16)}}),
            ),
            // the room revises the utterance before the save, in its place
            utterance(7, "yeah, that one"),
        ];
        let mut follow = Follow::new();
        for e in &events {
            let got = follow.push(e);
            assert_eq!(*got, summarize(&follow.t, now()), "after event {}", e.seq);
        }
    }

    #[test]
    fn a_batch_touching_a_finished_turns_note_still_sees_a_later_save() {
        let event = |seq: u64, kind: &str, body: serde_json::Value| -> Event {
            let mut line = json!({"seq": seq, "time": "2026-10-18T10:00:00Z", "type": kind});
            line[kind.replace('.', "_")] = body;
            serde_json::from_value(line).unwrap()
        };
        let utterance = |seq, text: &str| {
            event(
                seq,
                "voice",
                json!({"action": "utterance", "room": "r", "generation": 1,
                    "utterance_id": "1", "role": "user", "text": text}),
            )
        };
        let mut follow = Follow::new();
        for e in [
            event(1, "session", json!({"id": "s", "cwd": "/w"})),
            utterance(2, "yeah"),
            event(3, "turn.start", json!({"id": "t1"})),
            event(4, "message", json!({"role": "user", "text": "go"})),
            event(5, "turn.end", json!({"id": "t1", "status": "done"})),
            event(6, "voice", json!({"action": "end", "by": "me"})),
        ] {
            follow.push(&e);
        }
        // one batch: the early utterance revised, the end dropped by a
        // start, and a save in the dropped note's slot
        let got = follow.push_all(&[
            utterance(7, "yeah, that"),
            event(8, "voice", json!({"action": "start", "by": "me"})),
            event(
                9,
                "file.edit",
                json!({"client": "ev-desk-1", "edit": {"path": "/w/a.rs", "added": 2, "removed": 0,
                    "before_hash": "a".repeat(16), "after_hash": "b".repeat(16)}}),
            ),
        ]);
        assert_eq!(*got, summarize(&follow.t, now()));
    }

    #[test]
    fn revising_an_early_utterance_walks_no_save_again() {
        let event = |seq: u64, kind: &str, body: serde_json::Value| -> Event {
            let mut line = json!({"seq": seq, "time": "2026-10-18T10:00:00Z", "type": kind});
            line[kind.replace('.', "_")] = body;
            serde_json::from_value(line).unwrap()
        };
        let mut follow = Follow::new();
        let mut seq = 0;
        let mut next = |kind: &str, body: serde_json::Value| {
            seq += 1;
            event(seq, kind, body)
        };
        let utterance = |text: &str| {
            json!({"action": "utterance", "room": "r", "generation": 1,
                "utterance_id": "1", "role": "user", "text": text})
        };
        let mut events = vec![
            next("session", json!({"id": "s", "cwd": "/w"})),
            next("turn.start", json!({"id": "t1"})),
            next("message", json!({"role": "user", "text": "go"})),
            next("turn.end", json!({"id": "t1", "status": "done"})),
            next("voice", utterance("yeah")),
        ];
        let saves = 10_000;
        for _ in 0..saves {
            events.push(next(
                "file.edit",
                json!({"client": "ev-desk-1", "edit": {"path": "/w/a.rs", "added": 1, "removed": 0,
                    "before_hash": "a".repeat(16), "after_hash": "b".repeat(16)}}),
            ));
        }
        for e in &events {
            follow.push(e);
        }
        let walked = follow.z.walked;
        for n in 0..5 {
            let got = follow.push(&next("voice", utterance(&format!("yeah, take {n}"))));
            assert_eq!(*got, summarize(&follow.t, now()), "after correction {n}");
        }
        assert!(
            follow.z.walked - walked < 2 * NOTE_STRIDE,
            "the saves were walked again: {} entries",
            follow.z.walked - walked
        );
    }

    #[test]
    fn dropping_a_trailing_voice_note_walks_no_save_again() {
        let event = |seq: u64, kind: &str, body: serde_json::Value| -> Event {
            let mut line = json!({"seq": seq, "time": "2026-10-18T10:00:00Z", "type": kind});
            line[kind.replace('.', "_")] = body;
            serde_json::from_value(line).unwrap()
        };
        let mut follow = Follow::new();
        let mut seq = 0;
        let mut next = |kind: &str, body: serde_json::Value| {
            seq += 1;
            event(seq, kind, body)
        };
        let mut events = vec![
            next("session", json!({"id": "s", "cwd": "/w"})),
            next("turn.start", json!({"id": "t1"})),
            next("message", json!({"role": "user", "text": "go"})),
            next("turn.end", json!({"id": "t1", "status": "done"})),
        ];
        let saves = 50_000;
        for _ in 0..saves {
            events.push(next(
                "file.edit",
                json!({"client": "ev-desk-1", "edit": {"path": "/w/a.rs", "added": 1, "removed": 0,
                    "before_hash": "a".repeat(16), "after_hash": "b".repeat(16)}}),
            ));
        }
        for e in &events {
            follow.push(e);
        }
        // several restarts of a legacy voice: each end is dropped by the
        // start after it
        let walked = follow.z.walked;
        for _ in 0..5 {
            follow.push(&next("voice", json!({"action": "end", "by": "me"})));
            follow.push(&next("voice", json!({"action": "start", "by": "me"})));
        }
        assert!(
            follow.z.walked - walked < 5 * 2 * NOTE_STRIDE,
            "the saves were walked again: {} entries",
            follow.z.walked - walked
        );
        assert_eq!(
            *follow
                .z
                .current(&follow.t, follow.events, false, now(), None),
            summarize(&follow.t, now())
        );
    }

    /// The old toolbar's sum, from scratch: every successful edit call
    /// and every human save, repeats of a file included.
    fn old_totals(t: &Transcript) -> (u64, u64) {
        let mut sum = (0, 0);
        let mut add = |a: u64, r: u64| {
            sum.0 += a;
            sum.1 += r;
        };
        for entry in &t.entries {
            match entry {
                Entry::Note(ev_protocol::Note::FileEdit { edit, .. }) => {
                    add(edit.edit.added, edit.edit.removed);
                }
                Entry::Turn(turn) => {
                    for item in &turn.items {
                        match item {
                            Item::Note(ev_protocol::Note::FileEdit { edit, .. }) => {
                                add(edit.edit.added, edit.edit.removed);
                            }
                            Item::Tool(tool) => {
                                let ok = tool
                                    .result
                                    .as_ref()
                                    .filter(|r| !r.failed && !r.interrupted && !r.skipped);
                                if let Some(edit) = ok
                                    .and_then(|r| r.facts.as_ref())
                                    .and_then(|f| f.edit.as_ref())
                                {
                                    add(edit.added, edit.removed);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        sum
    }

    #[test]
    fn edit_totals_are_the_old_sum_at_every_event() {
        let mut seen = false;
        for name in ["multiturn", "timeline-study", "facts", "plan"] {
            let mut follow = Follow::new();
            let mut last = 0;
            for e in fixture(name) {
                let got = follow.push(&e);
                let want = old_totals(&follow.t);
                assert_eq!(
                    (got.edits.added, got.edits.removed),
                    want,
                    "{name} {}",
                    e.seq
                );
                last = e.seq;
                seen |= want.0 > 0;
            }
            // a human save after the last turn, then one between turns
            // in the session's workspace, which the totals are scoped to
            let cwd = follow.t.state.session.cwd.clone();
            let save = |seq: u64, added: u64| -> Event {
                serde_json::from_value(json!({
                    "seq": seq, "time": "2026-10-18T18:30:00Z", "type": "file.edit",
                    "file_edit": {"client": "person", "edit": {"path": format!("{cwd}/a.rs"),
                        "added": added, "removed": 2,
                        "before_hash": "a".repeat(16), "after_hash": "b".repeat(16)}}
                }))
                .unwrap()
            };
            for (n, added) in [(1, 5), (2, 7)] {
                let got = follow.push(&save(last + n, added));
                assert_eq!(
                    (got.edits.added, got.edits.removed),
                    old_totals(&follow.t),
                    "{name} save {n}"
                );
            }
        }
        assert!(seen, "no fixture had an edit");
    }

    #[test]
    fn only_edits_inside_the_workspace_are_counted() {
        let event = |seq: u64, kind: &str, body: serde_json::Value| -> Event {
            let mut line = json!({"seq": seq, "time": "2026-10-18T18:30:00Z", "type": kind});
            line[kind.replace('.', "_")] = body;
            serde_json::from_value(line).unwrap()
        };
        let write = |seq: u64, id: &str, path: &str, added: u64| {
            [
                event(
                    seq,
                    "message",
                    json!({"role": "assistant", "tool_calls": [{"id": id, "name": "write_file",
                        "arguments": {"path": path, "content": "x"}}]}),
                ),
                event(
                    seq + 1,
                    "message",
                    json!({"role": "tool", "tool_call_id": id, "text": "wrote",
                        "facts": {"edit": {"path": path, "added": added, "removed": 0}}}),
                ),
            ]
        };
        let mut events = vec![
            event(1, "session", json!({"id": "s", "cwd": "/work/repo"})),
            event(2, "turn.start", json!({"id": "t"})),
            event(3, "message", json!({"role": "user", "text": "go"})),
        ];
        events.extend(write(4, "a", "/work/repo/src/a.rs", 3));
        events.extend(write(6, "b", "/tmp/ev-dogfood/report.md", 154));
        events.extend(write(8, "c", "notes.md", 2));
        events.extend(write(10, "d", "/work/repo/../other/x.rs", 40));
        events.push(event(
            12,
            "file.edit",
            json!({"client": "person", "edit": {"path": "/tmp/scratch.txt",
                "added": 9, "removed": 1,
                "before_hash": "a".repeat(16), "after_hash": "b".repeat(16)}}),
        ));
        events.push(event(
            13,
            "file.edit",
            json!({"client": "person", "edit": {"path": "/work/repo/src/b.rs",
                "added": 5, "removed": 2,
                "before_hash": "a".repeat(16), "after_hash": "b".repeat(16)}}),
        ));
        let totals = summarize(&Transcript::from_events(&events), now()).edits;
        assert_eq!(
            (totals.added, totals.removed),
            (3 + 2 + 5, 2),
            "the write under /tmp, the one that leaves the workspace and the save \
             of a file outside it are left out"
        );
    }

    #[test]
    fn no_edits_read_as_plus_zero_zero() {
        assert_eq!(EditTotals::default().label(), "+0,0");
        assert_eq!(
            EditTotals {
                added: 10,
                removed: 0
            }
            .label(),
            "+10,0"
        );
        assert_eq!(
            EditTotals {
                added: 10,
                removed: 12
            }
            .label(),
            "+10,-12"
        );
    }

    #[test]
    fn a_summary_shares_the_memos_reads() {
        let mut follow = Follow::new();
        let (mut shared, mut running) = (false, false);
        let mut last = Arc::new(SessionSummary::default());
        for e in fixture("multiturn") {
            let summary = follow.push(&e);
            // an unchanged summary is the last one, which has its own maps.
            let same = Arc::ptr_eq(&summary, &last) || *summary == SessionSummary::default();
            last = Arc::clone(&summary);
            assert!(
                same || Arc::ptr_eq(&summary.reads, &follow.z.memo.reads),
                "{}",
                e.seq
            );
            shared |= !summary.reads.is_empty();
            running |= !summary.running_reads.is_empty();
        }
        assert!(shared && running, "shared {shared}, running {running}");
    }

    #[test]
    fn a_turn_without_a_counted_read_keeps_the_shared_reads() {
        let mut follow = Follow::new();
        let mut seq = 1;
        follow.push(
            &serde_json::from_value(json!({"seq":seq,"time":now(),"type":"session",
            "session":{"id":"fixture","cwd":"/workspace"}}))
            .unwrap(),
        );
        let mut first = None::<Arc<SessionSummary>>;
        for (n, (tool, failed)) in [
            ("read_file", false),
            ("shell", false),
            ("read_file", true),
            ("read_file", false),
        ]
        .into_iter()
        .enumerate()
        {
            let id = format!("t{n}");
            let events = [
                ("turn.start", json!({"id":id})),
                (
                    "message",
                    json!({"role":"assistant","tool_calls":[
                    {"id":id,"name":tool,"arguments":{"path":"a.rs"}}]}),
                ),
                (
                    "message",
                    json!({"role":"tool","tool_call_id":id,"text":"done","failed":failed}),
                ),
                ("turn.end", json!({"id":id,"status":"done"})),
            ]
            .map(|(kind, body)| {
                seq += 1;
                let mut event = json!({"seq":seq,"time":now(),"type":kind});
                event[kind.replace('.', "_")] = body;
                serde_json::from_value(event).unwrap()
            });
            let got = follow.push_all(&events);
            assert_eq!(*got, summarize(&follow.t, now()));
            if let Some(first) = &first {
                if n < 3 {
                    assert!(Arc::ptr_eq(&first.reads, &follow.z.memo.reads), "turn {n}");
                }
                assert_eq!(first.read("a.rs").unwrap().count, 1);
            } else {
                first = Some(Arc::clone(&got));
            }
            assert_eq!(got.read("a.rs").unwrap().count, if n == 3 { 2 } else { 1 });
        }
    }

    #[test]
    fn a_memo_takes_in_a_childs_change_to_a_finished_turn() {
        let mut follow = Follow::new();
        for e in fixture("subagent") {
            follow.push(&e);
        }
        let parent = follow.t.state.session.id.clone();
        let call = "call_f399e5bb35ec43649ca870dcad117475";
        for (seq, action, status) in [
            (11, "start", "starting"),
            (12, "update", "running"),
            (13, "update", "error"),
        ] {
            let e: Event = serde_json::from_value(json!({
                "seq": seq, "time": "2026-10-18T18:20:00Z", "type": "delegation",
                "delegation": {"action": action, "child": ev_protocol::child_id(&parent, call),
                    "call": call, "task": "Look", "cwd": "/w",
                    "permissions": "full-access", "status": status}
            }))
            .unwrap();
            let got = follow.push(&e);
            assert_eq!(*got, summarize(&follow.t, now()), "after {action} {status}");
        }
    }

    #[test]
    fn overlapping_calls_count_once() {
        let mut out = Timeline::default();
        let at = |s: i64| now() + chrono::Duration::seconds(s);
        stretches(
            &mut out,
            at(0),
            at(20),
            &mut [(at(4), at(18)), (at(4), at(19))],
        );
        assert_eq!(
            durations(&out),
            [
                (Activity::Model, 4000),
                (Activity::Tools, 15000),
                (Activity::Model, 1000)
            ]
        );
    }

    #[test]
    fn files_keep_the_strongest_touch() {
        let mut acc = Acc::default();
        let call = |name: &str, path: &str| ToolCall {
            id: "c".into(),
            name: name.into(),
            arguments: json!({ "path": path }),
        };
        touch(&mut acc, &call("read_file", "a.go"));
        touch(&mut acc, &call("edit_file", "a.go"));
        touch(&mut acc, &call("read_file", "a.go"));
        touch(&mut acc, &call("read_file", "b.go"));
        let files: Vec<_> = acc.files.iter().map(|(p, t)| (&**p, *t)).collect();
        assert_eq!(files, [("a.go", Touch::Edited), ("b.go", Touch::Read)]);

        let mut memo = Finished {
            acc,
            ..Finished::default()
        };
        let mut open = Acc::default();
        let before = published_files(&mut memo, &open);
        touch(&mut open, &call("read_file", "a.go"));
        touch(&mut open, &call("read_file", "b.go"));
        assert!(Arc::ptr_eq(&before, &published_files(&mut memo, &open)));

        touch(&mut open, &call("read_file", "c.go"));
        touch(&mut open, &call("write_file", "b.go"));
        touch(&mut open, &call("edit_file", "c.go"));
        let after = published_files(&mut memo, &open);
        let files: Vec<_> = after.iter().map(|(p, t)| (&**p, *t)).collect();
        assert_eq!(
            files,
            [
                ("a.go", Touch::Edited),
                ("b.go", Touch::Written),
                ("c.go", Touch::Edited)
            ]
        );
        assert_eq!(before.as_ref(), memo.acc.files);
        assert_eq!(before[1].1, Touch::Read);
    }

    fn timeline(stretches: &[(Activity, i64)]) -> Timeline {
        let mut line = Timeline::default();
        for &(kind, ms) in stretches {
            line.push(kind, ms);
        }
        line
    }

    fn durations(line: &Timeline) -> Vec<(Activity, i64)> {
        line.stretches
            .iter()
            .scan(0, |start, stretch| {
                let ms = stretch.end_ms - *start;
                *start = stretch.end_ms;
                Some((stretch.activity, ms))
            })
            .collect()
    }

    /// The old viewer's walk over every stretch, which the search must
    /// agree with.
    #[allow(clippy::cast_precision_loss)]
    fn walked(stretches: &[(Activity, i64)], n: usize) -> Vec<(Activity, f32)> {
        let total: i64 = stretches.iter().map(|(_, ms)| *ms).sum();
        if total <= 0 || n == 0 {
            return Vec::new();
        }
        let slice = total as f64 / n as f64;
        let mut out: Vec<(Activity, f32)> = Vec::new();
        let (mut stretch, mut used) = (0, 0.0_f64);
        for _ in 0..n {
            let (mut model, mut tools, mut left) = (0.0_f64, 0.0_f64, slice);
            while left > 1e-9 && stretch < stretches.len() {
                let (kind, ms) = stretches[stretch];
                let rest = ms as f64 - used;
                let take = rest.min(left);
                match kind {
                    Activity::Model => model += take,
                    Activity::Tools => tools += take,
                }
                left -= take;
                used += take;
                if used >= ms as f64 - 1e-9 {
                    stretch += 1;
                    used = 0.0;
                }
            }
            let kind = if tools > model {
                Activity::Tools
            } else {
                Activity::Model
            };
            let share = 1.0 / n as f32;
            match out.last_mut() {
                Some((last, part)) if *last == kind => *part += share,
                _ => out.push((kind, share)),
            }
        }
        out
    }

    #[test]
    fn thousands_of_stretches_draw_as_a_few_segments() {
        let stretches: Vec<_> = (0..8000)
            .map(|i| {
                if i % 2 == 0 {
                    (Activity::Model, 900)
                } else {
                    (Activity::Tools, 100)
                }
            })
            .collect();
        let (head, tail) = stretches.split_at(3001);
        let bar = segments([&timeline(head), &timeline(tail)], 120);
        assert!(bar.len() <= 120);
        let sum: f32 = bar.iter().map(|(_, p)| p).sum();
        assert!((sum - 1.0).abs() < 1e-3, "shares add up to {sum}");
        // one long tool stretch in the middle keeps its place and size.
        let mixed = [
            (Activity::Model, 500),
            (Activity::Tools, 1000),
            (Activity::Model, 500),
        ];
        let bar = segments([&timeline(&mixed[..1]), &timeline(&mixed[1..])], 100);
        assert_eq!(bar.len(), 3);
        assert!((bar[1].1 - 0.5).abs() < 0.02);
        let none = Timeline::default();
        assert_eq!(segments([&none, &none], 10), []);
    }

    #[test]
    fn the_search_draws_the_bar_as_the_walk_over_every_stretch_did() {
        let mut seed = 0x5eed_u64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for case in 0..300 {
            let count = 1 + usize::try_from(next(400)).unwrap();
            let stretches: Vec<_> = (0..count)
                .map(|_| {
                    let kind = if next(3) == 0 {
                        Activity::Tools
                    } else {
                        Activity::Model
                    };
                    (kind, 1 + i64::try_from(next(5000)).unwrap())
                })
                .collect();
            // joined as a timeline joins them, and split in two parts.
            let line = timeline(&stretches);
            let joined = durations(&line);
            let cut = usize::try_from(next(joined.len() as u64 + 1)).unwrap();
            let (head, tail) = joined.split_at(cut);
            for n in [1, 7, 100, SEGMENTS] {
                assert_eq!(
                    segments([&timeline(head), &timeline(tail)], n),
                    walked(&stretches, n),
                    "case {case}, {n} slices"
                );
            }
        }
        for name in ["multiturn", "subagent", "timeline-study", "timed"] {
            let t = transcript(name);
            let mut z = Summarizer::default();
            let summary = z.summarize(&t, now());
            assert_eq!(
                summary.bar.segments,
                walked(&durations(&z.memo.acc.line), SEGMENTS),
                "{name}"
            );
        }
    }

    fn read_tool(path: &str, facts: serde_json::Value) -> ToolCallItem {
        let time = now();
        ToolCallItem {
            message_seq: 0,
            recorded_approval: None,
            human_shell: false,
            time,
            call: ToolCall {
                id: "read".into(),
                name: "read_file".into(),
                arguments: json!({"path":path,"start_line":100}),
            },
            child: None,
            result: Some(ToolResult {
                seq: 0,
                attachments: None,
                time,
                text: String::new(),
                failed: false,
                interrupted: false,
                skipped: false,
                run: None,
                facts: Some(Box::new(serde_json::from_value::<Facts>(facts).unwrap())),
            }),
        }
    }

    #[test]
    fn only_successful_reads_count() {
        for status in [
            "pending",
            "failed",
            "interrupted",
            "skipped",
            "success",
            "other",
        ] {
            let mut tool = read_tool("file", json!({}));
            match status {
                "pending" => tool.result = None,
                "failed" => tool.result.as_mut().unwrap().failed = true,
                "interrupted" => tool.result.as_mut().unwrap().interrupted = true,
                "skipped" => tool.result.as_mut().unwrap().skipped = true,
                "other" => tool.call.name = "write_file".into(),
                _ => {}
            }
            let mut reads = Arc::default();
            add_read(&mut reads, &tool, 1, "/workspace");
            assert_eq!(reads.len(), usize::from(status == "success"), "{status}");
        }
    }

    #[test]
    fn aliases_merge_and_latest_read_replaces_location() {
        let mut reads = Arc::default();
        let done = read_tool("file", json!({})).result.unwrap().time;
        let read = |at: &FxHashMap<Arc<str>, ReadActivity>| at["file"];
        add_read(
            &mut reads,
            &read_tool(
                "ignored",
                json!({"read":{"path":"/workspace/./file","start":3,"end":8,"total":10}}),
            ),
            1,
            "/workspace",
        );
        add_read(&mut reads, &read_tool("./file", json!({})), 2, "/workspace");
        assert_eq!(
            read(&reads),
            ReadActivity {
                count: 2,
                turn: 2,
                lines: None,
                seq: 0,
                completed: done,
            }
        );
        add_read(
            &mut reads,
            &read_tool(
                "file",
                json!({"read":{"path":"","start":4,"end":7,"total":10}}),
            ),
            3,
            "/workspace",
        );
        assert_eq!(
            read(&reads),
            ReadActivity {
                count: 3,
                turn: 3,
                lines: Some((4, 7)),
                seq: 0,
                completed: done,
            }
        );
        for (start, end) in [(0, 0), (8, 7)] {
            add_read(
                &mut reads,
                &read_tool(
                    "file",
                    json!({"read":{"path":"file","start":start,"end":end,"total":10}}),
                ),
                4,
                "/workspace",
            );
            assert_eq!(read(&reads).lines, None);
        }
        add_read(
            &mut reads,
            &read_tool(
                "file",
                json!({"read":{"path":"/outside/file","start":1,"end":2,"total":2}}),
            ),
            5,
            "/workspace",
        );
        assert_eq!(read(&reads).count, 5);
    }

    #[test]
    fn persisted_sequence_overrides_wall_clock_order() {
        let mut a = read_tool("file", json!({"read":{"path":"file","start":8,"end":9}}));
        let mut b = read_tool("file", json!({"read":{"path":"file","start":2,"end":3}}));
        a.result.as_mut().unwrap().seq = 5;
        b.result.as_mut().unwrap().seq = 4;
        b.result.as_mut().unwrap().time += chrono::Duration::seconds(1);
        let mut reads = Arc::default();
        add_read(&mut reads, &a, 1, "/workspace");
        add_read(&mut reads, &b, 1, "/workspace");
        assert_eq!(reads["file"].lines, Some((8, 9)));
        assert_eq!(reads["file"].seq, 5);
    }

    #[test]
    fn nested_live_reads_match_the_memo_and_a_fresh_summary() {
        let messages = [
            json!({"type":"session","session":{"id":"session","cwd":"/workspace"}}),
            json!({"type":"turn.start","turn_start":{"id":"first"}}),
            json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"outer","name":"codemode","arguments":{}}]}}),
            json!({"type":"codemode.call","codemode_call":{"parent":"outer","call":{"id":"nested","name":"read_file","arguments":{"path":"./file"}}}}),
            json!({"type":"codemode.result","codemode_result":{"parent":"outer","call":"nested","text":"read","facts":{"read":{"path":"/workspace/file","start":2,"end":3,"total":3}}}}),
            json!({"type":"message","message":{"role":"tool","tool_call_id":"outer","text":"done"}}),
            json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"child","name":"subagent","arguments":{}}]}}),
            json!({"type":"message","message":{"role":"tool","tool_call_id":"child","text":"done"}}),
            json!({"type":"turn.end","turn_end":{"id":"first","status":"done"}}),
            json!({"type":"turn.start","turn_start":{"id":"second"}}),
            json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"next","name":"read_file","arguments":{"path":"file"}}]}}),
            json!({"type":"message","message":{"role":"tool","tool_call_id":"next","text":"read"}}),
            json!({"type":"turn.end","turn_end":{"id":"second","status":"done"}}),
        ];
        let mut follow = Follow::new();
        for (index, mut value) in messages.into_iter().enumerate() {
            value["seq"] = json!(index + 1);
            value["time"] = json!("2030-01-01T00:00:00Z");
            let event: Event = serde_json::from_value(value).unwrap();
            let summary = follow.push(&event);
            assert_eq!(*summary, summarize(&follow.t, now()), "event {index}");
            if index >= 4 {
                let second = index >= 11;
                assert_eq!(
                    summary.read("file").unwrap(),
                    ReadActivity {
                        count: if second { 2 } else { 1 },
                        turn: if second { 2 } else { 1 },
                        lines: if second { None } else { Some((2, 3)) },
                        seq: if second { 12 } else { 5 },
                        completed: now(),
                    }
                );
            } else {
                assert_eq!(summary.read("file"), None);
            }
        }
    }

    #[test]
    fn relative_paths_stay_inside_the_workspace() {
        assert_eq!(relative("/w/a/./b", "/w").as_deref(), Some("a/b"));
        assert_eq!(relative("a//b", "/w").as_deref(), Some("a/b"));
        assert_eq!(relative("/x/a", "/w"), None);
        assert_eq!(relative("a/../b", "/w"), None);
        assert_eq!(relative("/w", "/w"), None);
    }
}
