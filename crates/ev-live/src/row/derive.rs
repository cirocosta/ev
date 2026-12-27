//! The one function that turns a transcript into rows.
//!
//! It is driven by what the fold touched (`Transcript::take_touched`),
//! not by a guess about where the fold looked. [`EntryIndex`] keeps where
//! each entry's rows are: a turn is its head row, the rows of each item,
//! and its end row. An item has any number of rows (its own, its detail
//! rows, a group head in front of the first member of a group); the index
//! keeps each item's row offset and count, and the groups' running
//! totals. A touched item rebuilds only its own rows (and its group's
//! head); an item that joins a group inserts its rows and updates the head
//! without reading its siblings; an untouched row is reused as it is, so
//! `Tree::diff` between two snapshots reports only real changes and a
//! publish costs what the events touched, whatever the length of the open
//! turn.
//!
//! Text is never compared to find what changed: a touched item is rebuilt,
//! and a rebuilt row that equals the row it replaces is kept as it was
//! (same revision, same `Arc`). Every changed row gets the next value of
//! one per-follow counter as its `rev`, so a row id's revision only rises,
//! across rebuilds and across a reset.
//!
//! What cannot be done in place (an item that changes how it takes part
//! in a run, an item removed) derives the whole turn again, which keeps
//! the rows that did not change. The streamed text, as rows after the
//! last entry's rows, is kept in [`StreamState`].

use std::hash::Hasher;
use std::ops::Range;
use std::sync::Arc;

use ev_protocol::{Entry, Item, Streamed, Touched, Transcript, Turn};
use rustc_hash::{FxHashSet, FxHasher};

use super::entries;
use super::items::{self, first_plan, model_id};
use super::layout::{EntryKind, EntryRows, TurnRows, new_row};
use super::model::{Fold, Row, RowBody, ThinkingHead, ThinkingState};
use super::stream::StreamState;
use super::{Kind, RowId};
use crate::summary::CallAt;
use crate::tree::Tree;

/// Touches kept before duplicates are folded away.
const PENDING: usize = 4096;
/// Debug builds check that ids are unique up to this many rows.
#[cfg(debug_assertions)]
const UNIQUE_CHECK: usize = 2_000;

/// The rows that are no entry's.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Tail {
    #[default]
    None,
    /// The text the model streams.
    Stream,
    /// The line that says the model is on it.
    Waiting,
}

/// Where each entry's rows are, what the fold touched that is not yet
/// derived, and the stream text, so a fold that touched a few items
/// rewrites only their rows.
#[derive(Default)]
pub(crate) struct EntryIndex {
    pub(super) entries: Vec<EntryRows>,
    pub(super) waits: super::waits::WaitRows,
    /// Touches of items and entries already derived, not yet applied.
    pub(super) pending: Vec<Touched>,
    /// What follows the last entry's rows in the tree.
    pub(super) tail: Tail,
    /// That line, kept so that it stays the same row while the turn waits.
    waiting_row: Option<Row>,
    pub(super) stream: StreamState,
    /// The last `rev` handed out.
    pub(super) clock: u32,
    /// The transcript was replaced: derive everything again.
    pub(super) all: bool,
    /// The pieces of the item being derived; kept to reuse its room.
    pub(super) pieces: Vec<super::Piece>,
    pub(super) process_previews: super::process::Previews,
    /// The run of edits the last entries make, and whether its row at
    /// its head is behind it: a run grows in constant time per edit and
    /// its row is written once per derive.
    pub(super) edit_run: Option<entries::EditRun>,
    pub(super) edit_run_dirty: bool,
    /// The message this client starts the session with, until the journal
    /// has it.
    pub(crate) opening: Option<std::sync::Arc<str>>,
}

impl EntryIndex {
    /// exact root wait targets, validated against the final protocol state.
    pub(crate) fn wait_rows(&self, state: &ev_protocol::State) -> (Option<RowId>, Option<RowId>) {
        self.waits.targets(state)
    }

    /// Takes what the fold touched. A touch of something not derived yet
    /// is dropped: the entry or the new items are derived whole from the
    /// transcript. `touched` is left empty.
    pub(crate) fn absorb(&mut self, touched: &mut Vec<Touched>) {
        for touch in touched.drain(..) {
            if touch.is_all() {
                self.all = true;
                self.pending.clear();
                continue;
            }
            if self.all {
                continue;
            }
            let Some(entry) = self.entries.get(touch.entry) else {
                continue;
            };
            let last = touch.entry + 1 == self.entries.len();
            if last
                && touch
                    .item
                    .is_some_and(|item| item >= entry.turn.items.len())
            {
                continue;
            }
            self.pending.push(touch);
        }
        if self.pending.len() > PENDING {
            self.pending.sort_unstable();
            self.pending.dedup();
        }
    }

    /// Forgets every row but keeps the revision counter, so ids that come
    /// back after a reset carry higher revisions.
    pub(crate) fn reset(&mut self) {
        *self = Self {
            clock: self.clock,
            opening: self.opening.take(),
            all: true,
            ..Self::default()
        };
    }

    /// Shows `text` as the message the session starts with, or no longer.
    pub(crate) fn announce(&mut self, text: Option<std::sync::Arc<str>>) {
        self.opening = text;
        if self
            .entries
            .first()
            .is_some_and(|e| e.kind == EntryKind::Setup)
        {
            self.pending.push(Touched {
                entry: 0,
                item: None,
            });
        }
    }

    /// The streamed text was replaced, not extended.
    pub(crate) fn stream_reset(&mut self) {
        self.stream.reset();
    }

    /// The id of the first row of the newest user message, from the last
    /// turn that has one: the turns are found from the transcript's turn
    /// index, so the notes between them are not walked.
    pub(crate) fn latest_user_row(
        &self,
        transcript: &Transcript,
        rows: &Tree<Row>,
    ) -> Option<RowId> {
        transcript.turn_entries().rev().find_map(|at| {
            let entry = self.entries.get(at)?;
            let item = entry.turn.items.get(entry.turn.last_user? as usize)?;
            rows.get(entry.start + item.off as usize).map(|row| row.id)
        })
    }

    /// Where the call whose `Tool` row is `row` is: its entry and item.
    /// It reads each turn's calls, so it is for a question the user
    /// asked, not for a frame.
    pub(crate) fn tool_of(&self, transcript: &Transcript, row: RowId) -> Option<(usize, usize)> {
        for (at, rows) in self.entries.iter().enumerate() {
            let Some(Entry::Turn(turn)) = transcript.entries.get(at) else {
                continue;
            };
            if rows.kind != EntryKind::Turn {
                continue;
            }
            let found = turn.items.iter().position(
                |item| matches!(item, Item::Tool(tool) if super::items::tool_id(rows.key, &tool.call.id) == row),
            );
            if let Some(item) = found {
                return Some((at, item));
            }
        }
        None
    }

    /// Where the item one of whose rows is `row` is: its entry and item.
    /// It reads the rows of every turn, so it is for a question the user
    /// asked, not for a frame.
    pub(crate) fn item_of(&self, rows: &Tree<Row>, row: RowId) -> Option<(usize, usize)> {
        for (at, entry) in self.entries.iter().enumerate() {
            if entry.kind != EntryKind::Turn {
                continue;
            }
            for (item, rows_of) in entry.turn.items.iter().enumerate() {
                let start = entry.start + rows_of.off as usize;
                let hit = (start..start + rows_of.len as usize)
                    .any(|i| rows.get(i).is_some_and(|r| r.id == row));
                if hit {
                    return Some((at, item));
                }
            }
        }
        None
    }

    /// The row of the call `call` names, by its entry and item: O(log n)
    /// for the tree's descent, no search. None when the rows there are
    /// not the call's (it is shown by another row, or the rows moved).
    pub(crate) fn call_row(&self, rows: &Tree<Row>, call: &CallAt) -> Option<Row> {
        let entry = self.entries.get(call.entry as usize)?;
        let item = entry.turn.items.get(call.item as usize)?;
        // a group's head row may stand before the call's own row
        let first = entry.start + item.off as usize;
        [first, first + 1]
            .into_iter()
            .find_map(|at| rows.get(at).filter(|row| row.id == call.row).cloned())
    }

    /// Where the rows of item `item` of entry `entry` are, or those of
    /// the whole entry when `item` is none (a note that is an entry of
    /// its own): O(1), no search. None when the entry or the item has no
    /// rows yet.
    pub(crate) fn rows_of(&self, entry: usize, item: Option<usize>) -> Option<Range<usize>> {
        let rows = self.entries.get(entry)?;
        match item {
            None => Some(rows.start..rows.start + rows.len),
            Some(item) => {
                let item = rows.turn.items.get(item)?;
                let start = rows.start + item.off as usize;
                Some(start..start + item.len as usize)
            }
        }
    }

    /// One past the last entry's last row.
    pub(super) fn rows_end(&self) -> usize {
        self.entries.last().map_or(0, |e| e.start + e.len)
    }
}

/// The key of a turn's rows: its id and its place, so two turns with the
/// same (or no) id still differ.
pub(crate) fn turn_key(turn_id: &str, entry: usize) -> u64 {
    let mut hasher = FxHasher::default();
    hasher.write(turn_id.as_bytes());
    hasher.write_usize(entry);
    hasher.finish()
}

/// The id of the stream text: that of the assistant message that will
/// replace it. With no open turn it is keyed by the entry count.
/// Whether the turn has a row of the model's: a call that shows no row,
/// or a thought with nothing to say yet, is not one.
fn shows_work(turn: &Turn, entry: &EntryRows) -> bool {
    turn.items
        .iter()
        .zip(&entry.turn.items)
        .any(|(item, rows)| {
            rows.len > 0
                && matches!(
                    item,
                    Item::Assistant { .. }
                        | Item::Thinking { .. }
                        | Item::Tool(_)
                        | Item::Approval { .. }
                        | Item::Question { .. }
                )
        })
}

fn stream_id(transcript: &Transcript, index: &EntryIndex) -> RowId {
    match (transcript.entries.last(), index.entries.last()) {
        (Some(Entry::Turn(turn)), Some(rows)) if turn.end.is_none() => {
            model_id(rows.key, turn.calls.len())
        }
        _ => model_id(transcript.entries.len() as u64, usize::MAX),
    }
}

pub(super) struct Deriver<'a> {
    pub(super) transcript: &'a Transcript,
    pub(super) machine: &'a Arc<str>,
    pub(super) rows: &'a mut Tree<Row>,
    pub(super) index: &'a mut EntryIndex,
    /// Exclusive end of the items retained from before this pass.
    prior_items: (usize, usize),
    /// The calls that started processes this pass derived a report of:
    /// the report changed the surface on the call, which may be in a
    /// turn long past.
    origins: Vec<(usize, usize)>,
}

impl Deriver<'_> {
    /// Notes that item `item` of turn `entry` may report on a process
    /// that another call started. Looking is two lookups, and only a
    /// `shell` call can be a report.
    pub(super) fn note_report(&mut self, entry: usize, item: usize) {
        if self.prior_items == (0, 0) {
            return;
        }
        let Some(Entry::Turn(turn)) = self.transcript.entries.get(entry) else {
            return;
        };
        if !matches!(turn.items.get(item), Some(Item::Tool(t)) if t.call.name == "shell") {
            return;
        }
        if let Some(process) = self.transcript.shells.process((entry, item))
            && process.origin != (entry, item)
            && process.origin < self.prior_items
        {
            self.origins.push(process.origin);
        }
    }

    /// Derives the calls that started the processes the new reports
    /// belong to, once each: their surface now shows the reports. A
    /// call whose rows do not change keeps them, and a report is never
    /// the reason to derive its turn again.
    fn refresh_origins(&mut self) {
        let mut origins = std::mem::take(&mut self.origins);
        origins.sort_unstable();
        origins.dedup();
        for (entry, item) in origins {
            if (entry, item) < self.prior_items {
                self.rebuild_item(entry, item);
            }
        }
        // reports met while deriving the origins are of the same
        // processes: nothing more to do for them.
        self.origins.clear();
    }

    pub(super) fn detach(&mut self) {
        if self.index.tail != Tail::None {
            let end = self.index.rows_end();
            self.rows.truncate(end);
            self.index.tail = Tail::None;
        }
    }

    /// Replaces rows `range`, which belong to `entry`, with `new`, and
    /// moves the later entries. An equal row stays as it is.
    pub(super) fn replace(&mut self, entry: usize, range: Range<usize>, new: Vec<Row>) {
        if new.len() == range.len() {
            for (at, row) in range.zip(new) {
                if self.rows.get(at).is_some_and(|old| old.same(&row)) {
                    continue;
                }
                self.rows.set(at, row);
            }
            return;
        }
        self.detach();
        let delta = new.len().cast_signed() - range.len().cast_signed();
        self.rows.splice(range, new);
        let rows = &mut self.index.entries[entry];
        rows.len = rows.len.saturating_add_signed(delta);
        for later in &mut self.index.entries[entry + 1..] {
            later.start = later.start.saturating_add_signed(delta);
        }
    }

    pub(super) fn rows_of(&self, range: Range<usize>) -> Vec<Row> {
        self.rows.range(range).cloned().collect()
    }

    /// The rows of a session's sources before its first turn: the message
    /// that waits for them and the line under it. The first turn has both.
    fn setup_rows(&mut self, setup: &ev_protocol::Setup, old: &[Row]) -> Vec<Row> {
        let mut out = Vec::new();
        if super::setup::carried(self.transcript) {
            self.index.opening = None;
            return out;
        }
        // as deep as in the turn, so neither moves when it starts
        let mut pieces = Vec::new();
        if let Some(input) = super::setup::opening(self.transcript) {
            super::items::message(&input.text, &input.attachments, &mut pieces);
            self.index.opening = None;
        } else if let Some(text) = &self.index.opening {
            // the same rows the recorded message gets, so it does not move
            super::items::message(text, &[], &mut pieces);
        }
        let line = super::setup::line(setup, self.machine);
        let fold = super::items::setup_fold(&line);
        pieces.push(super::items::piece(u64::MAX - 1, 0, fold, line));
        let id = RowId::of(Kind::Setup, 0);
        super::layout::materialize(&mut self.index.clock, id, 1, pieces, old, &mut out);
        out
    }

    /// Derives entry `at`, which has no rows yet, after the last entry.
    fn derive_entry(&mut self, at: usize) {
        let transcript = self.transcript;
        let start = self.index.rows_end();
        let mut entry = EntryRows {
            start,
            len: 0,
            kind: EntryKind::Note,
            key: 0,
            turn: TurnRows::default(),
        };
        let mut rows = Vec::new();
        match &transcript.entries[at] {
            Entry::Turn(turn) => {
                self.flush_edit_run();
                self.index.edit_run = None;
                entry.kind = EntryKind::Turn;
                entry.key = turn_key(&turn.id, at);
                let (new, st) = self.layout_turn(at, entry.key, turn, None);
                rows = new;
                entry.turn = st;
            }
            Entry::Setup(setup) if !setup.sources.is_empty() => {
                entry.kind = EntryKind::Setup;
                rows = self.setup_rows(setup, &[]);
            }
            other => {
                entry.kind = EntryKind::of(other);
                let cwd = &transcript.state.session.cwd;
                let body = if entries::continues_run(transcript, at) {
                    // an edit of the file the last ones edited counts on
                    // the run's first row
                    let held = self.index.edit_run.filter(|r| r.end + 1 == at);
                    self.index.edit_run = match held {
                        Some(mut run) => {
                            run.push(transcript);
                            Some(run)
                        }
                        None => entries::EditRun::ending_at(transcript, at),
                    };
                    self.index.edit_run_dirty = true;
                    None
                } else {
                    // the run before is complete: its row takes its count
                    // before the tail moves on, whatever the batch
                    self.flush_edit_run();
                    self.index.edit_run = entries::EditRun::start(transcript, at);
                    entries::plain_entry(other, cwd, &transcript.state)
                };
                if let Some(body) = body {
                    let id = RowId::of(entry.kind.line_kind(), at as u64);
                    rows.push(new_row(&mut self.index.clock, id, 0, Fold::None, body));
                }
            }
        }
        entry.len = rows.len();
        self.detach();
        for row in rows {
            self.rows.push(row);
        }
        // entries are derived in order, past the last one derived
        debug_assert_eq!(at, self.index.entries.len());
        self.index.entries.push(entry);
    }

    /// Writes the run of edits' count on its first row, once a derive.
    fn flush_edit_run(&mut self) {
        if !std::mem::take(&mut self.index.edit_run_dirty) {
            return;
        }
        let Some(run) = self.index.edit_run else {
            return;
        };
        let Some(rows) = self.index.entries.get(run.head).filter(|r| r.len == 1) else {
            return;
        };
        let at = rows.start;
        let cwd = &self.transcript.state.session.cwd;
        let Some(body) = entries::run_body(self.transcript, &run, cwd) else {
            return;
        };
        if self.rows.get(at).is_some_and(|old| *old.body == body) {
            return;
        }
        let id = RowId::of(Kind::Note, run.head as u64);
        let row = new_row(&mut self.index.clock, id, 0, Fold::None, body);
        self.detach();
        self.rows.set(at, row);
    }

    /// Drops the rows of entries the transcript no longer has: a rewind
    /// or a dropped trailing note. A run of edits cut short is counted
    /// again from what is left.
    fn truncate_entries(&mut self) {
        let have = self.transcript.entries.len();
        if have < self.index.entries.len() {
            let cut = self.index.entries[have].start;
            self.detach();
            self.rows.truncate(cut);
            self.index.entries.truncate(have);
            self.index.waits.truncate(have);
            // a run of edits cut short counts only what is left
            if self.index.edit_run.is_some_and(|r| r.end >= have) {
                self.index.edit_run = have
                    .checked_sub(1)
                    .and_then(|last| entries::EditRun::ending_at(self.transcript, last));
                self.index.edit_run_dirty = true;
            }
        }
    }

    /// Brings entry `entry`'s rows to what the transcript now says: a note
    /// or a setup line in place, a turn's new items, head and end. An
    /// entry of another kind, or one that gained or lost its row, is
    /// derived again from there.
    fn refresh_entry(&mut self, entry: usize) {
        let transcript = self.transcript;
        let Some(current) = transcript.entries.get(entry) else {
            return;
        };
        let kind = self.index.entries[entry].kind;
        if EntryKind::of(current) != kind {
            self.replace_entry(entry);
            return;
        }
        if let Entry::Setup(setup) = current
            && !setup.sources.is_empty()
        {
            let rows = &self.index.entries[entry];
            let range = rows.start..rows.start + rows.len;
            let old = self.rows_of(range.clone());
            let new = self.setup_rows(setup, &old);
            self.replace(entry, range, new);
            return;
        }
        let Entry::Turn(turn) = current else {
            let cwd = &transcript.state.session.cwd;
            let body = entries::entry_body(transcript, entry, cwd, self.index.edit_run.as_ref());
            // an entry that gained or lost its row (a note popped and
            // another pushed in its place) is derived again from there
            if body.is_some() != (self.index.entries[entry].len == 1) {
                self.replace_entry(entry);
                return;
            }
            if let Some(body) = body {
                let at = self.index.entries[entry].start;
                if self.rows.get(at).is_some_and(|old| *old.body == body) {
                    return;
                }
                let id = RowId::of(kind.line_kind(), entry as u64);
                let row = new_row(&mut self.index.clock, id, 0, Fold::None, body);
                self.detach();
                self.rows.set(at, row);
            }
            return;
        };
        self.sync_items(entry);
        if self.index.entries[entry].turn.items.len() != turn.items.len() {
            return;
        }
        self.refresh_turn_head(entry, turn);
        let rows = &self.index.entries[entry];
        let (key, tail, end) = (rows.key, rows.turn.tail, rows.start + rows.len);
        let id = RowId::of(Kind::TurnEnd, key);
        let bubble = rows.turn.last_user.is_some();
        let cwd = &transcript.state.session.cwd;
        match (
            entries::turn_end(turn, key, self.machine, cwd, bubble),
            tail,
        ) {
            (Some(body), 1) => {
                if self.rows.get(end - 1).is_some_and(|old| *old.body == body) {
                    return;
                }
                let row = new_row(&mut self.index.clock, id, 1, Fold::None, body);
                self.detach();
                self.rows.set(end - 1, row);
            }
            (Some(body), _) => {
                let row = new_row(&mut self.index.clock, id, 1, Fold::None, body);
                self.index.entries[entry].turn.tail = 1;
                self.replace(entry, end..end, vec![row]);
                self.turn_ended(entry, turn);
            }
            (None, 1) => {
                self.index.entries[entry].turn.tail = 0;
                self.replace(entry, end - 1..end, Vec::new());
            }
            (None, _) => {}
        }
    }

    /// Derives entry `entry` again from scratch, in place of its old rows
    /// (the entry at this index is of another kind than the one derived).
    fn replace_entry(&mut self, entry: usize) {
        let from = self.index.entries[entry].start;
        self.detach();
        self.rows.truncate(from);
        self.index.entries.truncate(entry);
        self.index.waits.truncate(entry);
        self.prior_items = self.prior_items.min((entry, 0));
        for at in entry..self.transcript.entries.len() {
            self.derive_entry(at);
        }
    }

    /// Applies the touches that name rows already derived.
    fn apply_pending(&mut self) {
        let mut pending = std::mem::take(&mut self.index.pending);
        pending.sort_unstable();
        pending.dedup();
        for touch in &pending {
            // an earlier touch may have replaced the entries from here on.
            if touch.entry >= self.index.entries.len() {
                continue;
            }
            match touch.item {
                None => self.refresh_entry(touch.entry),
                Some(item) => {
                    self.sync_items(touch.entry);
                    self.rebuild_item(touch.entry, item);
                    self.rebuild_approved_call(touch.entry, item);
                    self.note_report(touch.entry, item);
                    // a plan call updates the plan row at the turn's first
                    // plan call, which also takes the row when this call
                    // is the one that records the plan.
                    if let Some(Entry::Turn(turn)) = self.transcript.entries.get(touch.entry)
                        && matches!(turn.items.get(item), Some(Item::Tool(t)) if t.is_plan())
                        && let Some(first) = first_plan(turn)
                        && first != item
                    {
                        self.rebuild_item(touch.entry, first);
                    }
                }
            }
        }
        pending.clear();
        self.index.pending = pending;
    }

    /// Derives what the transcript has beyond the entries derived: the
    /// open turn's new items, and new entries.
    fn extend(&mut self) {
        let derived = self.index.entries.len();
        if derived > 0 {
            self.sync_items(derived - 1);
        }
        for at in self.index.entries.len()..self.transcript.entries.len() {
            self.derive_entry(at);
        }
    }

    /// A running turn that has shown nothing says so, on the row that
    /// what it shows first takes over.
    fn finish_waiting(&mut self) {
        let key = match (self.transcript.entries.last(), self.index.entries.last()) {
            (Some(Entry::Turn(turn)), Some(entry))
                if turn.end.is_none()
                    && !turn.is_human_shell()
                    && !self.transcript.state.closed
                    && !shows_work(turn, entry) =>
            {
                entry.key
            }
            _ => {
                if self.index.tail == Tail::Waiting {
                    self.detach();
                }
                return;
            }
        };
        // every change to the rows before it takes it off first
        if self.index.tail == Tail::Waiting {
            return;
        }
        let id = RowId::of(Kind::Thinking, key);
        let row = match &self.index.waiting_row {
            Some(row) if row.id == id => row.clone(),
            _ => {
                let body = RowBody::Thinking(ThinkingHead {
                    state: ThinkingState::Live,
                    placeholder: true,
                    duration_ms: None,
                    truncated: false,
                    label: items::THINKING.into(),
                    preview: None,
                });
                new_row(&mut self.index.clock, id, 1, Fold::None, body)
            }
        };
        self.index.waiting_row = Some(row.clone());
        self.rows.push(row);
        self.index.tail = Tail::Waiting;
    }

    /// Writes the stream's rows after the last entry's rows, or removes
    /// them.
    fn finish_stream(&mut self, streamed: &Streamed, dirty: bool) {
        if streamed.text.is_empty() {
            self.index.stream.clear();
            if self.index.tail == Tail::Stream {
                self.detach();
            }
            self.finish_waiting();
            return;
        }
        if self.index.tail == Tail::Waiting {
            self.detach();
        }
        let id = stream_id(self.transcript, self.index);
        if self.index.tail == Tail::Stream && !dirty && self.index.stream.id() == Some(id) {
            return;
        }
        let open = matches!(
            self.transcript.entries.last(),
            Some(Entry::Turn(turn)) if turn.end.is_none()
        );
        let clock = &mut self.index.clock;
        let (first, old_len) =
            self.index
                .stream
                .update(id, u8::from(open), &streamed.text, &mut || {
                    *clock = clock.wrapping_add(1);
                    *clock
                });
        let end = self.index.rows_end();
        let new_len = self.index.stream.rows().len();
        if self.index.tail == Tail::Stream {
            for at in first..new_len {
                let row = self.index.stream.rows()[at].clone();
                if at < old_len {
                    self.rows.set(end + at, row);
                } else {
                    self.rows.push(row);
                }
            }
            if new_len < old_len {
                self.rows.truncate(end + new_len);
            }
        } else {
            for row in self.index.stream.rows() {
                self.rows.push(row.clone());
            }
        }
        // text that makes no row yet leaves the turn with nothing to show
        if new_len == 0 {
            self.index.tail = Tail::None;
            self.finish_waiting();
        } else {
            self.index.tail = Tail::Stream;
        }
    }
}

/// Brings `rows` to what `transcript` and the stream say, rewriting only
/// what the touches `index` absorbed name and what the transcript has
/// beyond the entries already derived. `stream_dirty` says the streamed
/// text changed.
pub(crate) fn derive(
    transcript: &Transcript,
    machine: &Arc<str>,
    streamed: &Streamed,
    stream_dirty: bool,
    rows: &mut Tree<Row>,
    index: &mut EntryIndex,
) {
    if index.all {
        index.reset();
        index.all = false;
        *rows = Tree::new();
    }
    let prior_items = index.entries.last().map_or((0, 0), |entry| {
        (index.entries.len() - 1, entry.turn.items.len())
    });
    let mut deriver = Deriver {
        transcript,
        machine,
        rows,
        index,
        prior_items,
        origins: Vec::new(),
    };
    deriver.truncate_entries();
    deriver.apply_pending();
    deriver.extend();
    deriver.flush_edit_run();
    deriver.refresh_origins();
    deriver.finish_stream(streamed, stream_dirty);
    #[cfg(debug_assertions)]
    if rows.len() <= UNIQUE_CHECK {
        assert!(
            duplicate_id(rows).is_none(),
            "two rows of one session share an id"
        );
    }
}

/// The first id that two rows of `rows` share, if any. Ids are unique
/// within a session.
pub fn duplicate_id(rows: &Tree<Row>) -> Option<RowId> {
    let mut seen = FxHashSet::default();
    rows.iter().map(|row| row.id).find(|id| !seen.insert(*id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::row::model::RowBody;
    use crate::row::{NoteKind, NoteRow};

    fn note(id: u64, rev: u32, text: &str) -> Row {
        Row {
            id: RowId(id),
            rev,
            depth: 0,
            fold: Fold::None,
            body: Arc::new(RowBody::Note(NoteRow {
                kind: NoteKind::Close,
                text: text.into(),
                detail: "".into(),
                lines: (0, 0),
            })),
        }
    }

    #[test]
    fn equal_length_replacements_do_not_rewrite_the_attached_stream() {
        for item_count in [64, 4096] {
            let transcript = Transcript::default();
            let machine = "local".into();
            let mut index = EntryIndex::default();
            index.entries.push(EntryRows {
                start: 0,
                len: 1,
                kind: EntryKind::Note,
                key: 0,
                turn: TurnRows::default(),
            });
            let mut streamed = Streamed {
                text: "- stable item\n".repeat(item_count),
                gap: false,
            };
            let original = note(1, 1, "original");
            let mut rows = Tree::new();
            rows.push(original.clone());
            let mut d = Deriver {
                transcript: &transcript,
                machine: &machine,
                rows: &mut rows,
                index: &mut index,
                prior_items: (0, 0),
                origins: Vec::new(),
            };
            d.finish_stream(&streamed, true);
            let retained = d.rows.clone();
            let mut edits = Vec::new();
            d.rows.take_changes(&mut edits);

            d.replace(0, 0..1, vec![original.clone()]);
            d.finish_stream(&streamed, false);
            assert!(d.rows.ptr_eq(&retained), "unchanged touch rebuilt the tree");
            assert!(d.rows.take_changes(&mut edits) && edits.is_empty());

            let replacement = note(1, 2, "updated");
            d.replace(0, 0..1, vec![replacement.clone()]);
            d.finish_stream(&streamed, false);
            assert!(d.rows.take_changes(&mut edits));
            assert_eq!(edits.len(), 1);
            assert_eq!(edits[0].old, 0..1);
            assert_eq!(edits[0].new, 0..1);
            assert!(d.rows.get(0).unwrap().same(&replacement));
            assert!(retained.get(0).unwrap().same(&original));
            assert!(
                d.rows
                    .range(1..d.rows.len())
                    .zip(retained.range(1..retained.len()))
                    .all(|(a, b)| a.same(b))
            );

            // An appended live row in the same pass still follows the updated entry.
            streamed.text.push_str("- another item\n");
            d.replace(0, 0..1, vec![original.clone()]);
            d.finish_stream(&streamed, true);
            assert!(d.rows.take_changes(&mut edits));
            assert!(
                edits
                    .iter()
                    .all(|edit| edit.old == (0..1) || edit.old.start >= item_count)
            );
            assert_eq!(d.rows.len(), item_count + 2);

            // A structural replacement changes where the stream is attached.
            d.replace(0, 0..1, vec![original, note(2, 3, "inserted")]);
            d.finish_stream(&streamed, false);
            assert_eq!(d.index.rows_end(), 2);
            assert_eq!(d.rows.len(), item_count + 3);
            assert!(
                d.rows
                    .range(2..d.rows.len())
                    .zip(d.index.stream.rows())
                    .all(|(a, b)| a.same(b))
            );
        }
    }
}
