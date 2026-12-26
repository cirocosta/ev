//! The text buffer: a rope with a line index, edits by byte range, an undo
//! history, and a log of changes that views use to keep what they built.
//!
//! # Why a rope
//!
//! The choice was a rope (`ropey`) or a piece table. A piece table edits in
//! O(pieces) and has no line index of its own, so a line index needs a
//! second tree that follows every edit. A rope keeps text and line counts
//! in one tree: an edit, `line_to_byte` and `byte_to_line` all cost
//! O(log n), and a clone is O(1) because nodes are shared, which is how a
//! worker thread (highlighting, search, the diff against `HEAD`) reads a
//! consistent snapshot while the UI thread goes on typing. `buffer`'s tests
//! measure the cost of a keystroke in a 50 MiB text.
//!
//! # Positions
//!
//! Every position is a byte offset on a character boundary. Cursor motion
//! goes by grapheme cluster ([`Buffer::next_boundary`],
//! [`Buffer::prev_boundary`]), and [`Buffer::floor_boundary`] moves any
//! offset to the start of its cluster. A line ends at `"\n"`; a `"\r"`
//! before it belongs to the terminator, not to the line's text
//! ([`Buffer::line_end`]), so a CRLF file keeps its carriage returns in the
//! rope and writes them back unchanged ([`Buffer::contents`]), and a text
//! without a final newline stays without one.
//!
//! # Revisions and changes
//!
//! Every edit raises [`Buffer::revision`] and appends a [`Change`] to a
//! bounded log. A view that retains per-line work (chunks, spans, row
//! counts) keeps the revision it last saw and asks
//! [`Buffer::changes_since`] for what happened; it shifts its line numbers
//! by each change and drops the lines the change touched. When the log no
//! longer reaches back that far, the view starts over.
//!
//! # History
//!
//! One undo step is what one Vim command did, or everything typed between
//! entering INSERT mode and leaving it ([`Buffer::open_step`],
//! [`Buffer::close_step`]). Adjacent typing and backspacing inside a step
//! fold into one [`Edit`], so a step costs what changed, not how many keys
//! made it. A step whose edits cancel out is dropped without clearing the
//! redo stack, like the old editor.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::ops::Range;

use ropey::Rope;
use unicode_segmentation::{GraphemeCursor, GraphemeIncomplete};

/// Steps of undo history kept; older ones are dropped.
pub const HISTORY: usize = 1000;
/// Changes the log keeps for views that were away.
const LOG: usize = 512;

/// The line ending a file uses, for the lines the editor adds.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Eol {
    /// `"\n"`.
    Lf,
    /// `"\r\n"`.
    CrLf,
}

impl Eol {
    /// The ending the first line of `text` has; LF when it has no line
    /// end.
    pub fn of(text: &str) -> Self {
        match text.find('\n') {
            Some(i) if i > 0 && text.as_bytes()[i - 1] == b'\r' => Eol::CrLf,
            _ => Eol::Lf,
        }
    }

    /// The terminator as text.
    pub fn as_str(self) -> &'static str {
        match self {
            Eol::Lf => "\n",
            Eol::CrLf => "\r\n",
        }
    }
}

/// A row and a byte column, as tree-sitter counts positions.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Point {
    /// The line, from 0.
    pub row: usize,
    /// Bytes from the line's start.
    pub column: usize,
}

/// One edit of the text, as a view or the highlighter needs to know it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// The revision the buffer has after this change.
    pub revision: u64,
    /// Where the edit starts, in bytes.
    pub start: usize,
    /// Bytes removed.
    pub removed: usize,
    /// Bytes inserted.
    pub inserted: usize,
    /// The line the edit starts on.
    pub line: usize,
    /// Line terminators the removed text held.
    pub removed_lines: usize,
    /// Line terminators the inserted text holds.
    pub inserted_lines: usize,
    /// Where the start sits, before and after.
    pub start_point: Point,
    /// Where the removed text ended, in the old text.
    pub old_end: Point,
    /// Where the inserted text ends, in the new text.
    pub new_end: Point,
}

/// A replacement, as the history keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    /// Where it happened.
    pub at: usize,
    /// What it took out.
    pub removed: String,
    /// What it put in.
    pub inserted: String,
}

/// What one undo reverts.
#[derive(Clone, Debug, Default)]
struct Step {
    edits: Vec<Edit>,
    /// The cursor to return to on undo, and to go on to on redo.
    before: usize,
    after: usize,
}

impl Step {
    /// Adds an edit, folding it into the last one when it continues it:
    /// typing after typing, or backspacing into what was typed.
    fn push(&mut self, edit: Edit) {
        if let Some(last) = self.edits.last_mut()
            && edit.at >= last.at
            && edit.at + edit.removed.len() == last.at + last.inserted.len()
        {
            last.inserted.truncate(edit.at - last.at);
            last.inserted.push_str(&edit.inserted);
            if last.removed == last.inserted {
                self.edits.pop();
            }
            return;
        }
        self.edits.push(edit);
    }
}

/// An immutable view of the text at one revision: cheap to make, safe to
/// hand to another thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    rope: Rope,
}

impl Snapshot {
    /// A snapshot of `text`, for code that has no buffer: a fenced block.
    pub fn from_text(text: &str) -> Self {
        Self {
            rope: Rope::from_str(text),
        }
    }

    /// The length in bytes.
    pub fn len(&self) -> usize {
        self.rope.len_bytes()
    }

    /// Whether the text is empty.
    pub fn is_empty(&self) -> bool {
        self.rope.len_bytes() == 0
    }

    /// The number of lines: a text that ends in a newline has an empty last
    /// line, and an empty text has one.
    pub fn line_count(&self) -> usize {
        self.rope.len_lines()
    }

    /// The offset where line `line` starts; the length for a line past the
    /// end.
    pub fn line_start(&self, line: usize) -> usize {
        if line >= self.rope.len_lines() {
            self.rope.len_bytes()
        } else {
            self.rope.line_to_byte(line)
        }
    }

    /// The line `offset` is on.
    pub fn line_of(&self, offset: usize) -> usize {
        self.rope.byte_to_line(offset.min(self.rope.len_bytes()))
    }

    /// The chunk of text holding byte `at`, and where the chunk starts.
    /// `None` at and past the end.
    pub fn chunk_at(&self, at: usize) -> Option<(&str, usize)> {
        let (chunk, start, _, _) = self.rope.get_chunk_at_byte(at)?;
        Some((chunk, start))
    }

    /// The bytes from `at` to the end of its chunk; empty at the end. For a
    /// parser's read callback.
    pub fn bytes_from(&self, at: usize) -> &[u8] {
        match self.chunk_at(at) {
            Some((chunk, start)) => &chunk.as_bytes()[at - start..],
            None => &[],
        }
    }

    /// The text of `range`, borrowed when it is in one chunk.
    pub fn slice(&self, range: Range<usize>) -> Cow<'_, str> {
        let end = range.end.min(self.rope.len_bytes());
        let start = range.start.min(end);
        let slice = self.rope.byte_slice(start..end);
        match slice.as_str() {
            Some(s) => Cow::Borrowed(s),
            None => Cow::Owned(slice.to_string()),
        }
    }

    /// The whole text, copied.
    pub fn to_text(&self) -> String {
        self.rope.to_string()
    }

    /// Where line `line` ends, before its terminator.
    pub fn line_end(&self, line: usize) -> usize {
        let start = self.line_start(line);
        let next = self.line_start(line + 1);
        let mut end = next;
        if end > start && self.byte(end - 1) == b'\n' {
            end -= 1;
            if end > start && self.byte(end - 1) == b'\r' {
                end -= 1;
            }
        }
        end
    }

    fn byte(&self, at: usize) -> u8 {
        self.rope.byte(at)
    }

    /// Literal matches of `query` starting at or after `from`, in order, not
    /// overlapping, never across a line end. `cancelled` is polled between
    /// chunks of text.
    pub fn find_all(
        &self,
        query: &str,
        from: usize,
        cancelled: &dyn Fn() -> bool,
    ) -> Vec<Range<usize>> {
        self.find_up_to(query, from, usize::MAX, cancelled)
    }

    pub(crate) fn find_up_to(
        &self,
        query: &str,
        from: usize,
        limit: usize,
        cancelled: &dyn Fn() -> bool,
    ) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        if limit == 0 || query.is_empty() || query.contains(['\n', '\r']) {
            return out;
        }
        let len = self.len();
        let step = 1 << 16;
        let mut at = from;
        while at + query.len() <= len {
            if cancelled() {
                return Vec::new();
            }
            let end = (at + step).min(len);
            // overlap by the query so a match across the cut is not missed
            let hi = (end + query.len()).min(len);
            let base = floor(self, at);
            let text = self.slice(base..ceil(self, hi));
            let mut next = end;
            for (i, _) in text.match_indices(query) {
                let found = base + i;
                if found < at {
                    continue;
                }
                if found >= end {
                    break;
                }
                out.push(found..found + query.len());
                if out.len() == limit {
                    return out;
                }
                next = next.max(found + query.len());
            }
            at = next.max(at + 1);
        }
        out
    }
}

/// `at` moved back to a character boundary.
fn floor(s: &Snapshot, mut at: usize) -> usize {
    at = at.min(s.len());
    while at > 0 && at < s.len() && !is_char_start(s.byte(at)) {
        at -= 1;
    }
    at
}

/// `at` moved forward to a character boundary.
fn ceil(s: &Snapshot, mut at: usize) -> usize {
    at = at.min(s.len());
    while at < s.len() && !is_char_start(s.byte(at)) {
        at += 1;
    }
    at
}

fn is_char_start(b: u8) -> bool {
    b & 0xC0 != 0x80
}

/// Names the text a save wrote, for [`Buffer::mark_saved_token`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SaveToken(Saved);

/// What identifies the saved text.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Saved {
    /// A text state: stable through undo and redo.
    State(u64),
    /// The text at one revision, taken while a step was open and the text
    /// had no state yet. Only that exact revision matches it; closing the
    /// step turns it into the step's state.
    Revision(u64),
}

/// The editable text.
pub struct Buffer {
    text: Snapshot,
    revision: u64,
    log: VecDeque<Change>,
    eol: Eol,
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    /// The step being built: INSERT mode, or a command with several edits.
    open: Option<Step>,
    /// The text that was last saved (or loaded).
    saved: Saved,
    /// Identifies the text state through undo and redo.
    state: u64,
    next_state: u64,
    states: Vec<u64>,
    redo_states: Vec<u64>,
    /// The state before the open step.
    open_from: u64,
}

impl Default for Buffer {
    fn default() -> Self {
        Self::new("")
    }
}

impl Buffer {
    /// A buffer holding `text`. The first line's ending decides the ending
    /// of lines the editor adds.
    pub fn new(text: &str) -> Self {
        Self::with_eol(text, Eol::of(text))
    }

    /// A buffer holding `text` whose added lines end in `eol`: for a text
    /// that is part of a file, whose ending is read from the whole.
    pub fn with_eol(text: &str, eol: Eol) -> Self {
        Self {
            text: Snapshot::from_text(text),
            revision: 0,
            log: VecDeque::new(),
            eol,
            undo: VecDeque::new(),
            redo: Vec::new(),
            open: None,
            saved: Saved::State(0),
            state: 0,
            next_state: 1,
            states: Vec::new(),
            redo_states: Vec::new(),
            open_from: 0,
        }
    }

    /// A copy-on-write snapshot of the current text.
    pub fn snapshot(&self) -> Snapshot {
        self.text.clone()
    }

    /// The length in bytes.
    pub fn len(&self) -> usize {
        self.text.len()
    }

    /// Whether the text is empty.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The text, copied: what a save sends.
    pub fn contents(&self) -> String {
        self.text.to_text()
    }

    /// The line ending the file uses.
    pub fn eol(&self) -> Eol {
        self.eol
    }

    /// Rises with every change to the text, undo and redo included.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The changes after revision `since`, oldest first, or `None` when the
    /// log no longer reaches back that far.
    pub fn changes_since(&self, since: u64) -> Option<impl Iterator<Item = &Change>> {
        if since == self.revision {
            return Some(self.log.iter().skip(self.log.len()));
        }
        let first = self.log.front()?;
        if first.revision > since + 1 {
            return None;
        }
        let skip = self.log.partition_point(|c| c.revision <= since);
        Some(self.log.iter().skip(skip))
    }

    // --- lines ---

    /// The number of lines; an empty text has one.
    pub fn line_count(&self) -> usize {
        self.text.line_count()
    }

    /// Where line `line` starts; the length for a line past the end.
    pub fn line_start(&self, line: usize) -> usize {
        self.text.line_start(line)
    }

    /// The line `offset` is on.
    pub fn line_of(&self, offset: usize) -> usize {
        self.text.line_of(offset)
    }

    /// Where line `line` ends, before its terminator.
    pub fn line_end(&self, line: usize) -> usize {
        self.text.line_end(line)
    }

    /// The start of the line `offset` is on.
    pub fn start_of_line(&self, offset: usize) -> usize {
        self.line_start(self.line_of(offset))
    }

    /// The end of the line `offset` is on, before its terminator.
    pub fn end_of_line(&self, offset: usize) -> usize {
        self.line_end(self.line_of(offset))
    }

    /// The text of `range`, borrowed when it lies in one chunk.
    pub fn slice(&self, range: Range<usize>) -> Cow<'_, str> {
        self.text.slice(range)
    }

    /// Counts Unicode scalars, clipping the range like a buffer slice.
    pub(crate) fn scalar_count(&self, range: Range<usize>) -> usize {
        let rope = &self.text.rope;
        let end = range.end.min(rope.len_bytes());
        let start = range.start.min(end);
        rope.byte_to_char(end) - rope.byte_to_char(start)
    }

    /// The byte at `at`, if there is one.
    pub fn byte(&self, at: usize) -> Option<u8> {
        (at < self.len()).then(|| self.text.byte(at))
    }

    /// The character starting at `at`, if any.
    pub fn char_at(&self, at: usize) -> Option<char> {
        let (chunk, start) = self.chunk_at(at)?;
        // a character never spans chunks: ropey cuts on boundaries
        chunk[at - start..].chars().next()
    }

    /// The character that ends at `at` and where it starts.
    pub fn prev_char(&self, at: usize) -> Option<(usize, char)> {
        let at = at.min(self.len());
        if at == 0 {
            return None;
        }
        let mut start = at - 1;
        while start > 0 && !is_char_start(self.text.byte(start)) {
            start -= 1;
        }
        self.char_at(start).map(|c| (start, c))
    }

    /// The text from `at` to the end of its chunk or to `end`, whichever
    /// comes first: one step of scanning a long range without copying it.
    /// Empty at the end of the text.
    pub fn chunk_piece(&self, at: usize, end: usize) -> &str {
        let Some((chunk, start)) = self.chunk_at(at) else {
            return "";
        };
        let rest = &chunk[at - start..];
        &rest[..rest.len().min(end.saturating_sub(at))]
    }

    /// A byte iterator starting at `at`, or just before it when reversed.
    pub(crate) fn bytes_at(&self, at: usize) -> ropey::iter::Bytes<'_> {
        self.text.rope.bytes_at(at)
    }

    fn chunk_at(&self, at: usize) -> Option<(&str, usize)> {
        self.text.chunk_at(at)
    }

    // --- boundaries ---

    /// Whether `at` is the start of a grapheme cluster (or the end).
    pub fn is_boundary(&self, at: usize) -> bool {
        if at == 0 || at >= self.len() {
            return at <= self.len();
        }
        let mut cursor = GraphemeCursor::new(at, self.len(), true);
        self.run(&mut cursor, GraphemeCursor::is_boundary)
            .unwrap_or(true)
    }

    /// The start of the cluster after the one `at` starts; the length at
    /// the end.
    pub fn next_boundary(&self, at: usize) -> usize {
        if at >= self.len() {
            return self.len();
        }
        // two ASCII bytes always part, except CR LF: the common case
        // without a cursor, which word motions over long words need
        let rope = &self.text.rope;
        if let (Some(a), Some(b)) = (rope.get_byte(at), rope.get_byte(at + 1))
            && a < 0x80
            && b < 0x80
            && a != b'\r'
        {
            return at + 1;
        }
        let mut cursor = GraphemeCursor::new(at, self.len(), true);
        self.run(&mut cursor, GraphemeCursor::next_boundary)
            .flatten()
            .unwrap_or(self.len())
    }

    /// The start of the cluster before `at`; 0 at the start.
    pub fn prev_boundary(&self, at: usize) -> usize {
        if at == 0 {
            return 0;
        }
        let at = at.min(self.len());
        let rope = &self.text.rope;
        if at >= 2
            && let (Some(a), Some(b)) = (rope.get_byte(at - 2), rope.get_byte(at - 1))
            && a < 0x80
            && b < 0x80
            && a != b'\r'
        {
            return at - 1;
        }
        let mut cursor = GraphemeCursor::new(at, self.len(), true);
        self.run(&mut cursor, GraphemeCursor::prev_boundary)
            .flatten()
            .unwrap_or(0)
    }

    /// `at` moved back to the start of its cluster.
    pub fn floor_boundary(&self, at: usize) -> usize {
        let at = at.min(self.len());
        // a char boundary first: ropey's byte_slice panics inside one
        let mut at = at;
        let rope = &self.text.rope;
        while at > 0 && rope.get_byte(at).is_some_and(|b| !is_char_start(b)) {
            at -= 1;
        }
        if self.is_boundary(at) {
            at
        } else {
            self.prev_boundary(at)
        }
    }

    /// Feeds chunks to a grapheme cursor until it answers.
    fn run<T>(
        &self,
        cursor: &mut GraphemeCursor,
        mut ask: impl FnMut(&mut GraphemeCursor, &str, usize) -> Result<T, GraphemeIncomplete>,
    ) -> Option<T> {
        let (mut chunk, mut start) = self.chunk_at(cursor.cur_cursor().min(self.len() - 1))?;
        loop {
            match ask(cursor, chunk, start) {
                Ok(v) => return Some(v),
                Err(GraphemeIncomplete::NextChunk) => {
                    let (c, s) = self.chunk_at(start + chunk.len())?;
                    chunk = c;
                    start = s;
                }
                Err(GraphemeIncomplete::PreContext(n)) => {
                    let (before, bstart) = self.chunk_at(n.saturating_sub(1))?;
                    cursor.provide_context(before, bstart);
                }
                Err(GraphemeIncomplete::PrevChunk) => {
                    let (c, s) = self.chunk_at(start.checked_sub(1)?)?;
                    chunk = c;
                    start = s;
                }
                Err(GraphemeIncomplete::InvalidOffset) => return None,
            }
        }
    }

    // --- editing ---

    /// Replaces `range` with `text`, records it in the history, and logs
    /// the change. Does nothing when the text there already equals `text`.
    /// Offsets must be on character boundaries.
    pub fn replace(&mut self, range: Range<usize>, text: &str) -> bool {
        let range = range.start.min(self.len())..range.end.min(self.len());
        if range.start > range.end {
            return false;
        }
        let removed = self.slice(range.clone()).into_owned();
        if removed == text {
            return false;
        }
        let edit = Edit {
            at: range.start,
            removed,
            inserted: text.to_owned(),
        };
        self.apply(edit.at, edit.removed.len(), &edit.inserted);
        if let Some(step) = self.open.as_mut() {
            step.push(edit);
        } else {
            // a lone edit is a step of its own
            let step = Step {
                edits: vec![edit],
                before: range.start,
                after: range.start + text.len(),
            };
            let from = self.state;
            self.commit(step, from);
        }
        true
    }

    /// Applies a byte-range replacement to the rope and logs it; no history.
    fn apply(&mut self, start: usize, removed_bytes: usize, inserted: &str) {
        let old_end = start + removed_bytes;
        let line = self.line_of(start);
        let line_start = self.line_start(line);
        let end_line = self.line_of(old_end);
        let old_end_point = Point {
            row: end_line,
            column: old_end - self.line_start(end_line),
        };
        let removed_lines = end_line - line;
        let inserted_lines = inserted.bytes().filter(|&b| b == b'\n').count();
        let start_point = Point {
            row: line,
            column: start - line_start,
        };
        let new_end = match inserted.rfind('\n') {
            Some(i) => Point {
                row: line + inserted_lines,
                column: inserted.len() - i - 1,
            },
            None => Point {
                row: line,
                column: start_point.column + inserted.len(),
            },
        };
        let rope = &mut self.text.rope;
        let from = rope.byte_to_char(start);
        if removed_bytes != 0 {
            let to = rope.byte_to_char(old_end);
            rope.remove(from..to);
        }
        if !inserted.is_empty() {
            rope.insert(from, inserted);
        }
        self.revision += 1;
        if self.log.len() == LOG {
            self.log.pop_front();
        }
        self.log.push_back(Change {
            revision: self.revision,
            start,
            removed: removed_bytes,
            inserted: inserted.len(),
            line,
            removed_lines,
            inserted_lines,
            start_point,
            old_end: old_end_point,
            new_end,
        });
    }

    /// Starts a step: edits until [`Buffer::close_step`] undo together.
    /// `cursor` is where undo returns to. Does nothing when one is open.
    pub fn open_step(&mut self, cursor: usize) {
        if self.open.is_none() {
            self.open = Some(Step {
                edits: Vec::new(),
                before: cursor,
                after: cursor,
            });
            self.open_from = self.state;
        }
    }

    /// Whether a step is open.
    pub fn step_open(&self) -> bool {
        self.open.is_some()
    }

    /// Ends the open step; `cursor` is where redo goes on to.
    pub fn close_step(&mut self, cursor: usize) {
        if let Some(mut step) = self.open.take() {
            step.after = cursor;
            let from = self.open_from;
            self.commit(step, from);
            self.settle_saved();
        }
    }

    fn commit(&mut self, step: Step, from: u64) {
        if step.edits.is_empty() || self.cancels(&step) {
            // nothing changed in the end: the state is the one before
            self.state = from;
            return;
        }
        if self.undo.len() == HISTORY {
            self.undo.pop_front();
            self.states.remove(0);
        }
        self.states.push(from);
        self.undo.push_back(step);
        self.redo.clear();
        self.redo_states.clear();
        self.state = self.next_state;
        self.next_state += 1;
    }

    /// Whether the step's edits, undone, give the text it has now: a block
    /// that typed and erased the same thing. Checked only for steps with
    /// several edits whose sizes cancel, and never for big texts.
    fn cancels(&self, step: &Step) -> bool {
        if step.edits.len() < 2 || self.len() > (1 << 20) {
            return false;
        }
        let (r, i) = step.edits.iter().fold((0, 0), |(r, i), e| {
            (r + e.removed.len(), i + e.inserted.len())
        });
        if r != i {
            return false;
        }
        let mut text = self.contents();
        for e in step.edits.iter().rev() {
            text.replace_range(e.at..e.at + e.inserted.len(), &e.removed);
        }
        self.text.rope == text.as_str()
    }

    /// Undoes one step; returns the cursor to go to. An open step closes
    /// first.
    pub fn undo(&mut self, cursor: usize) -> Option<usize> {
        self.close_step(cursor);
        let step = self.undo.pop_back()?;
        let from = self.states.pop().unwrap_or(0);
        for e in step.edits.iter().rev() {
            self.apply(e.at, e.inserted.len(), &e.removed);
        }
        let to = step.before;
        self.redo_states.push(self.state);
        self.state = from;
        self.redo.push(step);
        Some(to)
    }

    /// Redoes one step; returns the cursor to go to.
    pub fn redo(&mut self, cursor: usize) -> Option<usize> {
        self.close_step(cursor);
        let step = self.redo.pop()?;
        for e in &step.edits {
            self.apply(e.at, e.removed.len(), &e.inserted);
        }
        let to = step.after;
        let state = self.redo_states.pop().unwrap_or(self.state);
        self.states.push(self.state);
        self.state = state;
        if self.undo.len() == HISTORY {
            self.undo.pop_front();
            self.states.remove(0);
        }
        self.undo.push_back(step);
        Some(to)
    }

    /// Steps that undo would revert.
    pub fn undo_steps(&self) -> usize {
        self.undo.len()
    }

    /// Steps that redo would reapply.
    pub fn redo_steps(&self) -> usize {
        self.redo.len()
    }

    // --- saving ---

    /// Records that the text now is what the file holds.
    pub fn mark_saved(&mut self) {
        self.saved = self.identity().0;
    }

    /// Identifies the text as it is now, to be given to
    /// [`Buffer::mark_saved_token`] once a save of exactly this text is done.
    /// Text in an open step is named by its revision, so a save leaves the
    /// step open and the undo history as it was.
    pub fn save_token(&self) -> SaveToken {
        self.identity()
    }

    fn identity(&self) -> SaveToken {
        SaveToken(if self.open.as_ref().is_some_and(|s| !s.edits.is_empty()) {
            Saved::Revision(self.revision)
        } else {
            Saved::State(self.state)
        })
    }

    /// Records that the file holds the text `token` named.
    pub fn mark_saved_token(&mut self, token: SaveToken) {
        self.saved = token.0;
        self.settle_saved();
    }

    /// Turns a saved revision into a state once no step is open on it.
    fn settle_saved(&mut self) {
        if let Saved::Revision(r) = self.saved
            && r == self.revision
            && self.open.as_ref().is_none_or(|s| s.edits.is_empty())
        {
            self.saved = Saved::State(self.state);
        }
    }

    /// Whether the text differs from what was last saved (or loaded).
    pub fn dirty(&self) -> bool {
        match self.saved {
            Saved::State(s) => {
                self.open.as_ref().is_some_and(|o| !o.edits.is_empty()) || self.state != s
            }
            Saved::Revision(r) => r != self.revision,
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::assert_is_empty,
    clippy::type_complexity,
    clippy::format_collect,
    clippy::cast_possible_truncation
)]
mod tests {
    use super::*;

    fn text(b: &Buffer) -> String {
        b.contents()
    }

    #[test]
    fn lines_index_and_terminators() {
        let b = Buffer::new("ab\r\ncd\n\nlast");
        assert_eq!(b.line_count(), 4);
        assert_eq!((b.line_start(1), b.line_end(0), b.line_end(1)), (4, 2, 6));
        assert_eq!((b.line_start(3), b.line_end(3)), (8, 12));
        assert_eq!(b.eol(), Eol::CrLf);
        assert_eq!(Buffer::new("a\nb\r\n").eol(), Eol::Lf);
        // an empty text has one empty line; a final newline adds one
        assert_eq!(Buffer::new("").line_count(), 1);
        assert_eq!(Buffer::new("a\n").line_count(), 2);
    }

    #[test]
    fn crlf_and_a_missing_final_newline_survive() {
        let src = "one\r\ntwo\r\nthree";
        let mut b = Buffer::new(src);
        assert_eq!(b.contents(), src);
        b.replace(3..3, "!");
        b.replace(b.len()..b.len(), "?");
        assert_eq!(b.contents(), "one!\r\ntwo\r\nthree?");
    }

    #[test]
    fn grapheme_boundaries_keep_clusters_whole() {
        let b = Buffer::new("e\u{301}x\u{1f468}\u{200d}\u{1f469}y");
        let mut at = 0;
        let mut seen = vec![0];
        while at < b.len() {
            at = b.next_boundary(at);
            seen.push(at);
        }
        assert_eq!(seen, vec![0, 3, 4, 15, 16]);
        assert_eq!(b.prev_boundary(15), 4);
        assert_eq!(b.floor_boundary(2), 0);
        assert_eq!(b.floor_boundary(9), 4);
        assert!(b.is_boundary(3) && !b.is_boundary(1));
    }

    #[test]
    fn the_ascii_fast_path_agrees_with_the_cluster_rules() {
        use unicode_segmentation::UnicodeSegmentation;
        for text in [
            "ab\r\ncd\r\r\n\n",
            "a\u{301}bc\u{1f1fa}\u{1f1f8}d",
            "plain ascii",
        ] {
            let b = Buffer::new(text);
            let bounds: Vec<usize> = text
                .grapheme_indices(true)
                .map(|(i, _)| i)
                .chain([text.len()])
                .collect();
            for w in bounds.windows(2) {
                assert_eq!(b.next_boundary(w[0]), w[1], "{text:?} next {}", w[0]);
                assert_eq!(b.prev_boundary(w[1]), w[0], "{text:?} prev {}", w[1]);
            }
        }
    }

    #[test]
    fn undo_and_redo_restore_text_and_cursor() {
        let mut b = Buffer::new("hello");
        b.replace(0..1, "J");
        assert_eq!(text(&b), "Jello");
        assert_eq!(b.undo(1), Some(0));
        assert_eq!(text(&b), "hello");
        assert_eq!(b.redo(0), Some(1));
        assert_eq!(text(&b), "Jello");
        assert!(b.dirty());
        b.undo(0);
        assert!(!b.dirty());
    }

    #[test]
    fn typing_in_a_block_is_one_step_of_one_edit() {
        let mut b = Buffer::new("x");
        b.open_step(1);
        for (i, c) in "hello".chars().enumerate() {
            b.replace(1 + i..1 + i, &c.to_string());
        }
        b.replace(5..6, ""); // backspace
        b.close_step(5);
        assert_eq!(text(&b), "xhell");
        assert_eq!(b.undo_steps(), 1);
        assert_eq!(b.undo.back().unwrap().edits.len(), 1);
        assert_eq!(b.undo(5), Some(1));
        assert_eq!(text(&b), "x");
        b.redo(1);
        assert_eq!(text(&b), "xhell");
    }

    #[test]
    fn a_block_that_cancels_out_is_dropped_and_keeps_redo() {
        let mut b = Buffer::new("abc");
        b.replace(0..1, "");
        b.undo(0);
        assert_eq!(b.redo_steps(), 1);
        b.open_step(0);
        b.replace(0..0, "x");
        b.replace(1..1, "y");
        b.replace(0..1, "");
        b.replace(0..1, "");
        b.close_step(0);
        assert_eq!(b.undo_steps(), 0);
        assert_eq!(b.redo_steps(), 1);
        assert!(!b.dirty());
    }

    #[test]
    fn dirty_follows_the_saved_state_through_history() {
        let mut b = Buffer::new("a");
        b.replace(1..1, "b");
        b.mark_saved();
        assert!(!b.dirty());
        b.replace(2..2, "c");
        assert!(b.dirty());
        b.undo(0);
        assert!(!b.dirty());
        b.undo(0);
        assert!(b.dirty());
        b.redo(0);
        assert!(!b.dirty());
        // an open step with edits is dirty
        b.open_step(0);
        b.replace(0..0, "z");
        assert!(b.dirty());
    }

    #[test]
    fn the_log_tells_views_what_changed() {
        let mut b = Buffer::new("one\ntwo\nthree");
        let r0 = b.revision();
        b.replace(4..4, "a\nb\n");
        b.replace(0..3, "");
        let changes: Vec<_> = b.changes_since(r0).unwrap().copied().collect();
        assert_eq!(changes.len(), 2);
        assert_eq!(
            (
                changes[0].line,
                changes[0].removed_lines,
                changes[0].inserted_lines
            ),
            (1, 0, 2)
        );
        assert_eq!(changes[0].new_end, Point { row: 3, column: 0 });
        assert_eq!(changes[1].start_point, Point { row: 0, column: 0 });
        assert_eq!(b.changes_since(b.revision()).unwrap().count(), 0);
        for i in 0..LOG + 5 {
            b.replace(0..0, &i.to_string());
        }
        assert!(b.changes_since(r0).is_none());
        let latest = b.revision();
        let before_log = latest - LOG as u64;
        assert!(b.changes_since(before_log - 1).is_none());
        let revisions = b.changes_since(before_log).unwrap().map(|c| c.revision);
        assert!(revisions.eq(before_log + 1..=latest));
        let last = b.changes_since(latest - 1).unwrap().map(|c| c.revision);
        assert!(last.eq([latest]));
    }

    /// Small deterministic generator for the model test.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self, n: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((self.0 >> 33) as usize) % n.max(1)
        }
    }

    fn boundary(s: &str, mut at: usize) -> usize {
        at = at.min(s.len());
        while !s.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    /// 50,000 random edits, undos and redos against a `String`; line
    /// starts, line of offset and revision logs are checked as they go.
    #[test]
    fn randomized_against_a_string() {
        const PIECES: [&str; 9] = [
            "a",
            "xyz",
            "\n",
            "\r\n",
            " ",
            "é",
            "😀",
            "line one\nline two\n",
            "",
        ];
        let mut rng = Lcg(7);
        let mut model = String::from("start\nof the\r\ntext é😀\n");
        let mut b = Buffer::new(&model);
        let mut history: Vec<String> = Vec::new();
        let mut future: Vec<String> = Vec::new();
        for op in 0..50_000 {
            match rng.next(10) {
                0..=6 => {
                    let a = boundary(&model, rng.next(model.len() + 1));
                    let z = boundary(&model, (a + rng.next(12)).min(model.len()));
                    let piece = PIECES[rng.next(PIECES.len())];
                    let before = model.clone();
                    if b.replace(a..z, piece) {
                        history.push(before);
                        future.clear();
                    }
                    model.replace_range(a..z, piece);
                }
                7 => {
                    if let Some(prev) = history.pop() {
                        future.push(std::mem::replace(&mut model, prev));
                        b.undo(0).unwrap();
                    } else {
                        assert!(b.undo(0).is_none());
                    }
                }
                8 => {
                    if let Some(next) = future.pop() {
                        history.push(std::mem::replace(&mut model, next));
                        b.redo(0).unwrap();
                    }
                }
                _ => {}
            }
            if history.len() > HISTORY {
                history.remove(0);
            }
            if op % 97 == 0 {
                assert_eq!(b.contents(), model, "op {op}");
                let lines: Vec<usize> = std::iter::once(0)
                    .chain(model.match_indices('\n').map(|(i, _)| i + 1))
                    .collect();
                assert_eq!(b.line_count(), lines.len());
                for (n, &s) in lines.iter().enumerate().step_by(7) {
                    assert_eq!(b.line_start(n), s);
                    assert_eq!(b.line_of(s), n);
                }
            }
        }
        assert_eq!(b.contents(), model);
    }

    #[test]
    fn line_index_after_random_edits_matches_a_scan() {
        let mut rng = Lcg(99);
        let mut model = String::new();
        let mut b = Buffer::new("");
        for _ in 0..3000 {
            let a = boundary(&model, rng.next(model.len() + 1));
            let z = boundary(&model, (a + rng.next(6)).min(model.len()));
            let piece = ["x\n", "\n", "ab", "\r\n", ""][rng.next(5)];
            b.replace(a..z, piece);
            model.replace_range(a..z, piece);
            let starts: Vec<usize> = std::iter::once(0)
                .chain(model.match_indices('\n').map(|(i, _)| i + 1))
                .collect();
            assert_eq!(b.line_count(), starts.len());
            let probe = rng.next(starts.len());
            assert_eq!(b.line_start(probe), starts[probe]);
            let at = boundary(&model, rng.next(model.len() + 1));
            let want = starts.partition_point(|&s| s <= at) - 1;
            assert_eq!(b.line_of(at), want);
        }
    }

    #[test]
    fn snapshots_do_not_see_later_edits() {
        let mut b = Buffer::new("abc");
        let s = b.snapshot();
        b.replace(0..3, "xyz");
        assert_eq!(s.to_text(), "abc");
        assert_eq!(b.contents(), "xyz");
    }

    #[test]
    fn find_all_is_literal_and_stays_inside_lines() {
        let b = Buffer::new("aaa\nab ab\nxab");
        let s = b.snapshot();
        let hits = s.find_all("ab", 0, &|| false);
        assert_eq!(hits, vec![4..6, 7..9, 11..13]);
        assert!(s.find_all("a\nb", 0, &|| false).is_empty());
        assert_eq!(s.find_all("aa", 0, &|| false), vec![0..2]);
    }

    #[test]
    fn bounded_find_keeps_the_first_matches_without_scanning_the_rest() {
        let buffer = Buffer::new(&"é".repeat(100_000));
        let snapshot = buffer.snapshot();
        let polls = std::cell::Cell::new(0);
        let matches = snapshot.find_up_to("é", 0, 3, &|| {
            polls.set(polls.get() + 1);
            false
        });
        assert_eq!(matches, vec![0..2, 2..4, 4..6]);
        assert_eq!(polls.get(), 1);
        assert!(
            snapshot
                .find_up_to("é", 0, 0, &|| unreachable!())
                .is_empty()
        );
    }

    /// A keystroke in a 50 MiB text must cost a tree path, not a copy.
    #[test]
    fn a_keystroke_in_fifty_mebibytes_is_cheap() {
        let line = "the quick brown fox jumps over the lazy dog 0123456789\n";
        let big = line.repeat(50 * 1024 * 1024 / line.len());
        let t = std::time::Instant::now();
        let mut b = Buffer::new(&big);
        let open = t.elapsed();
        let mid = boundary(&big, big.len() / 2);
        let t = std::time::Instant::now();
        for i in 0..1000 {
            b.replace(mid + i..mid + i, "x");
        }
        let per_key = t.elapsed() / 1000;
        let t = std::time::Instant::now();
        let n = b.line_count();
        let at = b.line_start(n / 2);
        let find = t.elapsed();
        println!("50 MiB: open {open:?}, {per_key:?} per keystroke, line index {find:?}");
        assert!(n > 900_000 && at > 0);
        assert!(per_key < std::time::Duration::from_millis(1), "{per_key:?}");
    }
}
