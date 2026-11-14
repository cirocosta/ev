//! The one function that turns a transcript into rows.
//!
//! It is driven by what the fold touched (`Transcript::take_touched`),
//! not by a guess about where the fold looked. [`EntryIndex`] keeps where
//! each entry's rows are: a turn is its start row, one row per item, and
//! its end row. A touched item rebuilds its own row in place; a new item
//! appends; an untouched row is reused as it is, so `Tree::diff` between
//! two snapshots reports only real changes and a publish costs what the
//! events touched, whatever the length of the open turn.
//!
//! Text is never compared, by address or by content: a touched row is
//! rebuilt, an untouched one is not read. Every rebuilt row gets the next
//! value of one per-follow counter as its `rev`, so a row id's revision
//! only rises, across rebuilds and across a reset.
//!
//! Seam for the richer feed model: an item is one row today, so item `i`
//! of an entry sits at `start + 1 + i`. A model with several rows per
//! item keeps a range per item here instead; nothing outside this file
//! reads the layout.

use std::hash::Hasher;
use std::ops::Range;
use std::sync::Arc;

use ev_protocol::{Entry, Item, Note, Streamed, ToolCall, ToolCallItem, Touched, Transcript, Turn};
use rustc_hash::FxHasher;

use super::{Kind, Row, RowBody, RowId, ToolState, text_key};
use crate::tree::Tree;

/// Touches kept before duplicates are folded away.
const PENDING: usize = 4096;
/// Debug builds check that ids are unique up to this many rows.
#[cfg(debug_assertions)]
const UNIQUE_CHECK: usize = 20_000;

#[derive(Copy, Clone, PartialEq, Eq)]
enum EntryKind {
    Setup,
    Note,
    Turn,
}

/// Where one entry's rows are.
struct EntryRows {
    /// The entry's first row.
    start: usize,
    kind: EntryKind,
    /// What the entry's row ids mix in: the turn's id and its place.
    key: u64,
    /// Items derived.
    items: usize,
    /// Rows after the items: one when the turn's end row exists.
    tail: usize,
    /// The next call of the turn an assistant item will meet.
    call: usize,
}

impl EntryRows {
    /// The row of derived item `item`.
    fn item_at(&self, item: usize) -> usize {
        self.start + 1 + item
    }

    /// One past the entry's last row.
    fn end(&self) -> usize {
        self.start + 1 + self.items + self.tail
    }
}

/// Where each entry's rows are, what the fold touched that is not yet
/// derived, and the stream tail, so a fold that touched a few items
/// rewrites only their rows.
#[derive(Default)]
pub(crate) struct EntryIndex {
    entries: Vec<EntryRows>,
    /// Touches of items and entries already derived, not yet applied.
    pending: Vec<Touched>,
    /// The row after the last entry's rows; the stream tail follows it.
    rows_end: usize,
    /// The tail row, when text streams.
    stream: Option<Row>,
    /// Whether the tree's row at `rows_end` is `stream`.
    stream_live: bool,
    /// The last `rev` handed out.
    clock: u32,
    /// The transcript was replaced: derive everything again.
    all: bool,
}

impl EntryIndex {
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
            if last && touch.item.is_some_and(|item| item >= entry.items) {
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
            all: true,
            ..Self::default()
        };
    }

    fn rev(&mut self) -> u32 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }
}

fn tool_state(item: &ToolCallItem) -> ToolState {
    match &item.result {
        None => ToolState::Running,
        Some(r) if r.failed || r.interrupted || r.skipped => ToolState::Failed,
        Some(_) => ToolState::Done,
    }
}

/// A one-line summary of a call: its command, path, or the like, else
/// its arguments.
fn tool_summary(call: &ToolCall) -> String {
    const KEYS: [&str; 6] = ["command", "path", "pattern", "query", "url", "description"];
    let text = call
        .arguments
        .as_object()
        .and_then(|args| KEYS.iter().find_map(|key| args.get(*key)?.as_str()))
        .map_or_else(|| call.arguments.to_string(), str::to_owned);
    let line = text.lines().next().unwrap_or_default();
    let end = line
        .char_indices()
        .nth(160)
        .map_or(line.len(), |(at, _)| at);
    line[..end].to_owned()
}

fn note_text(note: &Note) -> String {
    match note {
        Note::ModeTransition { transition, .. } => format!("mode: {transition:?}"),
        Note::PeerMail {
            delivered: true, ..
        } => "peer mail (delivered)".into(),
        Note::PeerMail { .. } | Note::PeerMailHistory { .. } => "peer mail".into(),
        Note::ForkCreated { .. } => "fork created".into(),
        Note::ForkOrigin { .. } => "forked from another session".into(),
        Note::DiagramRepair(_) => "diagram repair".into(),
        Note::FileEdit { .. } => "file edit".into(),
        Note::Discard { reason, .. } => format!("discarded: {reason}"),
        Note::CompactRequested { .. } => "compaction requested".into(),
        Note::Compact { .. } => "compacted".into(),
        Note::Close { .. } => "closed".into(),
        Note::Voice { .. } => "voice".into(),
        Note::Error(error) => error.to_string(),
    }
}

/// Mixes a second key into a first, so ids keyed by a name that is
/// unique only within a turn (a segment, a call, an approval) differ
/// between turns.
fn mix(turn: u64, name: u64) -> u64 {
    turn.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(23) ^ name
}

/// The key of a turn's rows: its id and its place, so two turns with
/// the same (or no) id still differ.
fn turn_key(turn_id: &str, entry: usize) -> u64 {
    let mut hasher = FxHasher::default();
    hasher.write(turn_id.as_bytes());
    hasher.write_usize(entry);
    hasher.finish()
}

/// The id of the assistant message that is the `call`th of its turn, and
/// of the stream tail before it.
fn model_id(turn_key: u64, call: usize) -> RowId {
    RowId::of(
        Kind::Model,
        turn_key ^ (call as u64).wrapping_mul(0xff51_afd7_ed55_8ccd),
    )
}

/// The call of `turn` whose first item is `at`; past the calls when none.
fn call_of(turn: &Turn, at: usize) -> usize {
    turn.calls
        .iter()
        .position(|call| call.item == Some(at))
        .unwrap_or(turn.calls.len())
}

/// What a row will hold, and its id and depth.
struct Built {
    id: RowId,
    depth: u8,
    body: RowBody,
}

impl Built {
    fn new(id: RowId, depth: u8, body: RowBody) -> Self {
        Self { id, depth, body }
    }
}

/// The call an assistant item at `at` belongs to. With `cursor`, the
/// caller walks the items in order and the search resumes where it
/// stopped; without, the call is found from the start.
fn next_call(turn: &Turn, at: usize, cursor: Option<&mut usize>) -> usize {
    let Some(cursor) = cursor else {
        return call_of(turn, at);
    };
    while *cursor < turn.calls.len() && turn.calls[*cursor].item != Some(at) {
        *cursor += 1;
    }
    let found = *cursor;
    *cursor += 1;
    found
}

/// A call's row body. Its name and summary never change, so a rebuild
/// reuses the previous ones.
fn tool_body(tool: &ToolCallItem, previous: Option<&RowBody>) -> RowBody {
    let (name, summary) = match previous {
        Some(RowBody::Tool { name, summary, .. }) => (Arc::clone(name), Arc::clone(summary)),
        _ => (
            tool.call.name.as_str().into(),
            tool_summary(&tool.call).into(),
        ),
    };
    RowBody::Tool {
        name,
        summary,
        state: tool_state(tool),
        output: tool.result.as_ref().map(|r| r.text.as_str().into()),
    }
}

/// The row of item `at` of `turn`. `call` is the next call to meet, kept
/// by the caller across items; `None` for a rebuild of one item, which
/// finds its call. `previous` is the row's old body: a call's name and
/// summary never change, so they are reused.
fn build_item(
    key: u64,
    turn: &Turn,
    at: usize,
    call: Option<&mut usize>,
    previous: Option<&RowBody>,
) -> Built {
    let position = mix(key, at as u64 + 1);
    match &turn.items[at] {
        Item::User { seq, text, .. } => Built::new(
            RowId::of(Kind::User, *seq),
            1,
            RowBody::User {
                text: text.as_str().into(),
            },
        ),
        Item::Assistant { text, .. } => Built::new(
            model_id(key, next_call(turn, at, call)),
            1,
            RowBody::Assistant {
                text: text.as_str().into(),
            },
        ),
        Item::Thinking { segment, text, .. } => Built::new(
            RowId::of(Kind::Thinking, mix(key, text_key(segment))),
            1,
            RowBody::Thinking {
                text: text.as_str().into(),
            },
        ),
        Item::Tool(tool) => Built::new(
            RowId::of(Kind::Tool, mix(key, text_key(&tool.call.id))),
            1,
            tool_body(tool, previous),
        ),
        Item::Approval {
            approval, decision, ..
        } => {
            let state = match decision {
                None => "pending",
                Some(d) if d.approved => "approved",
                Some(_) => "denied",
            };
            Built::new(
                RowId::of(Kind::Approval, mix(key, text_key(&approval.id))),
                1,
                RowBody::Note {
                    text: format!("approval: {} {state}", approval.tool).into(),
                },
            )
        }
        Item::Question {
            question, answer, ..
        } => {
            let state = if answer.is_some() {
                "answered"
            } else {
                "waiting"
            };
            Built::new(
                RowId::of(Kind::Question, mix(key, text_key(&question.id))),
                1,
                RowBody::Note {
                    text: format!("question: {state}").into(),
                },
            )
        }
        Item::Memory { .. } => Built::new(
            RowId::of(Kind::Note, position),
            1,
            RowBody::Note {
                text: "memory recalled".into(),
            },
        ),
        Item::Note(note) => Built::new(
            RowId::of(Kind::Note, position),
            1,
            RowBody::Note {
                text: note_text(note).into(),
            },
        ),
    }
}

/// The start row of a turn.
fn build_start(transcript: &Transcript, entry: usize, key: u64) -> Built {
    let number = u32::try_from(transcript.turn_number(entry)).unwrap_or(u32::MAX);
    Built::new(
        RowId::of(Kind::TurnStart, key),
        0,
        RowBody::TurnStart { turn: number },
    )
}

/// The end row of a turn that ended.
fn build_end(turn: &Turn, key: u64) -> Option<Built> {
    let (_, end) = turn.end.as_ref()?;
    Some(Built::new(
        RowId::of(Kind::TurnEnd, key),
        0,
        RowBody::TurnEnd {
            status: end.status.as_str().into(),
        },
    ))
}

/// The row of an entry that is not a turn.
fn build_plain(entry: &Entry, at: usize) -> Option<Built> {
    match entry {
        Entry::Setup(setup) => Some(Built::new(
            RowId::of(Kind::Setup, at as u64),
            0,
            RowBody::Setup {
                cwd: setup.path.as_str().into(),
            },
        )),
        Entry::Note(note) => Some(Built::new(
            RowId::of(Kind::Note, at as u64),
            0,
            RowBody::Note {
                text: note_text(note).into(),
            },
        )),
        Entry::Turn(_) => None,
    }
}

/// The id of the stream tail: that of the assistant message that will
/// replace it. With no open turn it is keyed by the entry count.
fn stream_id(transcript: &Transcript, index: &EntryIndex) -> RowId {
    match (transcript.entries.last(), index.entries.last()) {
        (Some(Entry::Turn(turn)), Some(rows)) if turn.end.is_none() => {
            model_id(rows.key, turn.calls.len())
        }
        _ => model_id(transcript.entries.len() as u64, usize::MAX),
    }
}

struct Deriver<'a> {
    transcript: &'a Transcript,
    rows: &'a mut Tree<Row>,
    index: &'a mut EntryIndex,
}

impl Deriver<'_> {
    fn row(&mut self, built: Built) -> Row {
        Row {
            id: built.id,
            rev: self.index.rev(),
            depth: built.depth,
            body: Arc::new(built.body),
        }
    }

    /// Puts a row after the last entry's rows. It takes the stream tail's
    /// slot when there is one; the tail is written again at the end.
    fn append(&mut self, row: Row) {
        let at = self.index.rows_end;
        if at < self.rows.len() {
            self.rows.set(at, row);
            self.index.stream_live = false;
        } else {
            self.rows.push(row);
        }
        self.index.rows_end += 1;
    }

    /// Replaces rows `range`, which belong to `entry`, with `new`, and
    /// moves the later entries. The caller updates the entry's counts.
    fn splice(&mut self, entry: usize, range: Range<usize>, new: Vec<Row>) {
        if new.len() == range.len() {
            for (at, row) in range.zip(new) {
                self.rows.set(at, row);
            }
            return;
        }
        let delta = new.len().cast_signed() - range.len().cast_signed();
        if range.is_empty() && range.start == self.index.rows_end {
            for row in new {
                self.append(row);
            }
            return;
        }
        self.rows.splice(range, new);
        self.index.rows_end = self.index.rows_end.saturating_add_signed(delta);
        for later in &mut self.index.entries[entry + 1..] {
            later.start = later.start.saturating_add_signed(delta);
        }
    }

    /// Derives entry `at`, which has no rows yet, after the last entry.
    fn derive_entry(&mut self, at: usize) {
        let transcript = self.transcript;
        let start = self.index.rows_end;
        let mut rows = EntryRows {
            start,
            kind: EntryKind::Note,
            key: 0,
            items: 0,
            tail: 0,
            call: 0,
        };
        match &transcript.entries[at] {
            Entry::Turn(turn) => {
                rows.kind = EntryKind::Turn;
                rows.key = turn_key(&turn.id, at);
                let built = build_start(transcript, at, rows.key);
                let row = self.row(built);
                self.append(row);
                for item in 0..turn.items.len() {
                    let built = build_item(rows.key, turn, item, Some(&mut rows.call), None);
                    let row = self.row(built);
                    self.append(row);
                }
                rows.items = turn.items.len();
                if let Some(built) = build_end(turn, rows.key) {
                    let row = self.row(built);
                    self.append(row);
                    rows.tail = 1;
                }
            }
            entry => {
                rows.kind = if matches!(entry, Entry::Setup(_)) {
                    EntryKind::Setup
                } else {
                    EntryKind::Note
                };
                if let Some(built) = build_plain(entry, at) {
                    let row = self.row(built);
                    self.append(row);
                }
            }
        }
        if at < self.index.entries.len() {
            self.index.entries[at] = rows;
        } else {
            self.index.entries.push(rows);
        }
    }

    /// Drops the rows of entries the transcript no longer has.
    fn truncate_entries(&mut self) {
        let have = self.transcript.entries.len();
        if have < self.index.entries.len() {
            let cut = self.index.entries[have].start;
            self.rows.truncate(cut);
            self.index.entries.truncate(have);
            self.index.rows_end = cut;
            self.index.stream_live = false;
        }
    }

    /// Brings the rows of turn `entry`'s items to the transcript's count:
    /// derives the new ones and drops the removed ones.
    fn sync_items(&mut self, entry: usize) {
        let transcript = self.transcript;
        let Some(Entry::Turn(turn)) = transcript.entries.get(entry) else {
            return;
        };
        let rows = &self.index.entries[entry];
        if rows.kind != EntryKind::Turn || rows.items == turn.items.len() {
            return;
        }
        let (key, have, mut call) = (rows.key, rows.items, rows.call);
        let at = rows.item_at(have);
        let now = turn.items.len();
        if now > have {
            let mut new = Vec::with_capacity(now - have);
            for item in have..now {
                let built = build_item(key, turn, item, Some(&mut call), None);
                new.push(self.row(built));
            }
            self.splice(entry, at..at, new);
        } else {
            let from = self.index.entries[entry].item_at(now);
            self.splice(entry, from..at, Vec::new());
        }
        let rows = &mut self.index.entries[entry];
        rows.items = now;
        rows.call = call;
    }

    /// Rebuilds item `item` of turn `entry` in place.
    fn rebuild_item(&mut self, entry: usize, item: usize) {
        let transcript = self.transcript;
        let Some(Entry::Turn(turn)) = transcript.entries.get(entry) else {
            return;
        };
        let rows = &self.index.entries[entry];
        if rows.kind != EntryKind::Turn || item >= rows.items.min(turn.items.len()) {
            return;
        }
        let at = rows.item_at(item);
        let key = rows.key;
        let previous = self.rows.get(at).map(|row| Arc::clone(&row.body));
        let built = build_item(key, turn, item, None, previous.as_deref());
        let row = self.row(built);
        self.rows.set(at, row);
    }

    /// Rebuilds what an entry-level touch names: a turn's end row, or the
    /// whole of a setup or a note.
    fn refresh_entry(&mut self, entry: usize) {
        let transcript = self.transcript;
        let Some(current) = transcript.entries.get(entry) else {
            return;
        };
        let rows = &self.index.entries[entry];
        let same_kind = matches!(
            (current, rows.kind),
            (Entry::Turn(_), EntryKind::Turn)
                | (Entry::Setup(_), EntryKind::Setup)
                | (Entry::Note(_), EntryKind::Note)
        );
        let Entry::Turn(turn) = current else {
            if same_kind {
                if let Some(built) = build_plain(current, entry) {
                    let (at, row) = (rows.start, self.row(built));
                    self.rows.set(at, row);
                }
            } else {
                self.replace_entry(entry);
            }
            return;
        };
        if !same_kind {
            self.replace_entry(entry);
            return;
        }
        // the start row holds the turn's number, which never changes.
        let (key, tail, end) = (rows.key, rows.tail, rows.end());
        match (build_end(turn, key), tail) {
            (Some(built), 1) => {
                let row = self.row(built);
                self.rows.set(end - 1, row);
            }
            (Some(built), _) => {
                let row = self.row(built);
                self.splice(entry, end..end, vec![row]);
                self.index.entries[entry].tail = 1;
            }
            (None, 1) => {
                self.splice(entry, end - 1..end, Vec::new());
                self.index.entries[entry].tail = 0;
            }
            (None, _) => {}
        }
    }

    /// Derives entry `entry` again from scratch, in place of its old rows
    /// (the entry at this index is of another kind than the one derived).
    fn replace_entry(&mut self, entry: usize) {
        // everything after it is derived again too: its rows moved.
        let from = self.index.entries[entry].start;
        self.rows.truncate(from);
        self.index.entries.truncate(entry);
        self.index.rows_end = from;
        self.index.stream_live = false;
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

    /// Writes the stream tail after the last entry's rows, or removes it.
    fn finish_stream(&mut self, streamed: &Streamed, dirty: bool) {
        let end = self.index.rows_end;
        if streamed.text.is_empty() {
            self.index.stream = None;
            self.index.stream_live = false;
            if self.rows.len() > end {
                self.rows.truncate(end);
            }
            return;
        }
        let id = stream_id(self.transcript, self.index);
        let current = self.index.stream.as_ref().filter(|row| row.id == id);
        if self.index.stream_live && !dirty && current.is_some() {
            return;
        }
        let built = Built::new(
            id,
            1,
            RowBody::Stream {
                text: streamed.text.as_str().into(),
            },
        );
        let row = self.row(built);
        if self.rows.len() > end {
            self.rows.set(end, row.clone());
            if self.rows.len() > end + 1 {
                self.rows.truncate(end + 1);
            }
        } else {
            self.rows.push(row.clone());
        }
        self.index.stream = Some(row);
        self.index.stream_live = true;
    }
}

/// Brings `rows` to what `transcript` and the stream say, rewriting only
/// what the touches `index` absorbed name and what the transcript has
/// beyond the entries already derived. `stream_dirty` says the streamed
/// text changed.
pub(crate) fn derive(
    transcript: &Transcript,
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
    let mut deriver = Deriver {
        transcript,
        rows,
        index,
    };
    deriver.truncate_entries();
    deriver.apply_pending();
    deriver.extend();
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
    let mut seen = rustc_hash::FxHashSet::default();
    rows.iter().map(|row| row.id).find(|id| !seen.insert(*id))
}
