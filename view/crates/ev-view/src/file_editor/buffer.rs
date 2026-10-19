use std::borrow::Cow;
use std::collections::VecDeque;
use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

/// Undo steps kept; older ones are dropped.
const HISTORY: usize = 100;

/// One replacement in the text: what it removed at `at`, and what it put
/// there.
struct Edit {
    at: usize,
    removed: String,
    inserted: String,
}

impl Edit {
    fn texts(&self, undo: bool) -> (&str, &str) {
        if undo {
            (&self.inserted, &self.removed)
        } else {
            (&self.removed, &self.inserted)
        }
    }
}

/// simultaneous edits, ordered and disjoint in pre-patch byte coordinates.
/// history keeps only changed bytes; unchanged gaps are copied during replay.
struct Patch {
    edits: Vec<Edit>,
}

impl Patch {
    fn replacement<'a>(&'a self, text: &str, undo: bool) -> (Range<usize>, Cow<'a, str>) {
        if let [edit] = self.edits.as_slice() {
            let (from, to) = edit.texts(undo);
            return (edit.at..edit.at + from.len(), Cow::Borrowed(to));
        }
        let start = self.edits[0].at;
        let mut end = start;
        let mut removed = 0;
        let mut inserted = 0;
        let mut replacement = String::new();
        for edit in &self.edits {
            let at = if undo {
                edit.at - removed + inserted
            } else {
                edit.at
            };
            let (from, to) = edit.texts(undo);
            debug_assert!(end <= at, "patch edits must be ordered and disjoint");
            replacement.push_str(&text[end..at]);
            replacement.push_str(to);
            end = at + from.len();
            removed += edit.removed.len();
            inserted += edit.inserted.len();
        }
        (start..end, Cow::Owned(replacement))
    }
}

/// What one undo reverts: an insert block, or one normal command.
struct Step {
    patches: Vec<Patch>,
    /// where the cursor goes back to on undo, and on to on redo.
    before: usize,
    after: usize,
}

impl Step {
    fn at(cursor: usize) -> Self {
        Self {
            patches: Vec::new(),
            before: cursor,
            after: cursor,
        }
    }

    /// folds adjacent typing, backspacing and composing into one edit,
    /// without coalescing across a simultaneous block patch.
    fn push(&mut self, patch: Patch) {
        if let Some(last) = self.patches.last_mut()
            && let ([last], [edit]) = (last.edits.as_mut_slice(), patch.edits.as_slice())
            && edit.at >= last.at
            && edit.at + edit.removed.len() == last.at + last.inserted.len()
        {
            last.inserted.truncate(edit.at - last.at);
            last.inserted.push_str(&edit.inserted);
            if last.removed == last.inserted {
                self.patches.pop();
            }
            return;
        }
        self.patches.push(patch);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VisualMode {
    Character,
    Line,
    Block,
}

struct Visual {
    mode: VisualMode,
    anchor: usize,
    column: usize,
}

struct BlockInsert {
    at: usize,
    end: usize,
    targets: Vec<(usize, usize)>,
}

pub struct Buffer {
    text: String,
    /// the offset each line starts at, the first always 0.
    lines: Vec<usize>,
    /// what Enter inserts: the file's own line ending.
    newline: &'static str,
    /// counts changes to the text.
    revision: u64,
    pub cursor: usize,
    pub insert: bool,
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    /// the step an insert block is building.
    block: Option<Step>,
    pending: String,
    goal: Option<usize>,
    visual: Option<Visual>,
    block_insert: Option<BlockInsert>,
}

impl Default for Buffer {
    fn default() -> Self {
        Self::new(String::new())
    }
}

impl Buffer {
    pub fn new(text: String) -> Self {
        let lines = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        let crlf = text.find('\n').is_some_and(|i| text[..i].ends_with('\r'));
        Self {
            text,
            lines,
            newline: if crlf { "\r\n" } else { "\n" },
            revision: 0,
            cursor: 0,
            insert: false,
            undo: VecDeque::new(),
            redo: Vec::new(),
            block: None,
            pending: String::new(),
            goal: None,
            visual: None,
            block_insert: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn visual_mode(&self) -> Option<VisualMode> {
        self.visual.as_ref().map(|v| v.mode)
    }

    pub fn clear_visual(&mut self) {
        self.visual = None;
        self.goal = None;
        self.pending.clear();
    }

    /// byte ranges in document order; block ranges include empty rows.
    pub fn visual_ranges(&self) -> Vec<Range<usize>> {
        self.visual_ranges_for_rows(0..self.rows())
    }

    /// selection ranges clipped to the requested viewport rows.
    pub fn visual_ranges_for_rows(&self, rows: Range<usize>) -> Vec<Range<usize>> {
        let rows = rows.start.min(self.rows())..rows.end.min(self.rows());
        if rows.is_empty() {
            return Vec::new();
        }
        let Some(v) = &self.visual else {
            return Vec::new();
        };
        let first = v.anchor.min(self.cursor);
        let last = v.anchor.max(self.cursor);
        if self.row(first) >= rows.end || self.row(last) < rows.start {
            return Vec::new();
        }
        match v.mode {
            VisualMode::Character | VisualMode::Line => {
                let range = self.linear_visual_range(v.mode, first, last);
                let start = range.start.max(self.row_start(rows.start));
                let end = range
                    .end
                    .min(self.lines.get(rows.end).copied().unwrap_or(self.text.len()));
                std::iter::once(start..end).collect()
            }
            VisualMode::Block => {
                let column = self
                    .goal
                    .unwrap_or_else(|| self.display_column(self.cursor));
                let left = v.column.min(column);
                let right = v.column.max(column) + 1;
                (self.row(first).max(rows.start)..(self.row(last) + 1).min(rows.end))
                    .map(|row| self.block_range(row, left, right))
                    .collect()
            }
        }
    }

    fn linear_visual_range(&self, mode: VisualMode, first: usize, last: usize) -> Range<usize> {
        if mode == VisualMode::Line {
            let end = self
                .lines
                .get(self.row(last) + 1)
                .copied()
                .unwrap_or(self.text.len());
            self.line_start(first)..end
        } else {
            first..self.next_at(last)
        }
    }

    /// block rows are joined with LF, without padding or a trailing LF.
    pub fn visual_text(&self) -> Option<String> {
        self.visual.as_ref()?;
        let parts: Vec<&str> = self
            .visual_ranges()
            .into_iter()
            .map(|r| &self.text[r])
            .collect();
        Some(parts.join("\n"))
    }

    fn display_column(&self, offset: usize) -> usize {
        self.text[self.line_start(offset)..offset]
            .graphemes(true)
            .fold(0, |col, g| col + Self::column_width(g, col))
    }

    pub(super) fn column_width(grapheme: &str, column: usize) -> usize {
        if grapheme == "\t" { 4 - column % 4 } else { 1 }
    }

    fn block_range(&self, row: usize, left: usize, right: usize) -> Range<usize> {
        let start = self.row_start(row);
        let end = self.row_end(row);
        let mut range = end..end;
        let mut column = 0;
        for (i, g) in self.text[start..end].grapheme_indices(true) {
            if column >= right {
                break;
            }
            let next = column + Self::column_width(g, column);
            if column < right && next > left {
                range.start = range.start.min(start + i);
                range.end = start + i + g.len();
            }
            column = next;
        }
        range
    }

    fn toggle_visual(&mut self, mode: VisualMode) {
        if self.visual_mode() == Some(mode) {
            self.clear_visual();
        } else if let Some(v) = &mut self.visual {
            v.mode = mode;
        } else {
            self.visual = Some(Visual {
                mode,
                anchor: self.cursor,
                column: self.display_column(self.cursor),
            });
        }
    }

    fn visual_command(&mut self, key: &str) -> bool {
        if self.visual.is_none() || !matches!(key, "d" | "x" | "y" | "c") {
            return false;
        }
        let mode = self.visual_mode().unwrap();
        let mut ranges = self.visual_ranges();
        self.clear_visual();
        if key == "y" {
            return true;
        }
        let targets = match (mode, key) {
            (VisualMode::Block, "c") => self.block_targets(&ranges),
            (VisualMode::Line, _) => {
                self.line_edit_range(&mut ranges[0], key);
                Vec::new()
            }
            _ => Vec::new(),
        };
        self.enter();
        self.splice_many(&ranges, "");
        self.cursor = ranges[0].start;
        if mode == VisualMode::Block && key == "c" {
            self.block_insert = Some(BlockInsert {
                at: self.cursor,
                end: self.cursor,
                targets,
            });
        }
        if key != "c" {
            self.insert = false;
            if let Some(step) = self.block.take() {
                self.commit(step);
            }
        }
        true
    }

    fn block_targets(&self, ranges: &[Range<usize>]) -> Vec<(usize, usize)> {
        ranges
            .iter()
            .skip(1)
            .filter(|r| !r.is_empty())
            .map(|r| (self.row(r.start), r.start - self.line_start(r.start)))
            .collect()
    }

    fn line_edit_range(&self, range: &mut Range<usize>, key: &str) {
        if key == "c" {
            if range.start < range.end {
                range.end = self.line_end(range.end - 1);
            }
            return;
        }
        // deleting the final row takes its preceding separator too.
        if range.end == self.text.len()
            && self.row(range.start) > 0
            && (!self.text.ends_with('\n') || range.start == range.end)
        {
            range.start = self.row_end(self.row(range.start) - 1);
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn newline(&self) -> &'static str {
        self.newline
    }

    /// how many lines the text has; an empty text has one.
    pub fn rows(&self) -> usize {
        self.lines.len()
    }

    /// the line an offset is on, from 0.
    pub fn row(&self, offset: usize) -> usize {
        self.lines.partition_point(|&start| start <= offset) - 1
    }

    pub fn row_start(&self, row: usize) -> usize {
        self.lines[row]
    }

    /// where a line's text ends, before its "\n" or "\r\n".
    pub fn row_end(&self, row: usize) -> usize {
        let Some(&next) = self.lines.get(row + 1) else {
            return self.text.len();
        };
        let newline = next - 1;
        if newline > self.lines[row] && self.text.as_bytes()[newline - 1] == b'\r' {
            newline - 1
        } else {
            newline
        }
    }

    pub fn line_start(&self, offset: usize) -> usize {
        self.row_start(self.row(offset))
    }

    pub fn line_end(&self, offset: usize) -> usize {
        self.row_end(self.row(offset))
    }

    /// the start of the line above or below the one `offset` is on.
    pub fn adjacent(&self, offset: usize, down: bool) -> Option<usize> {
        let row = self.row(offset);
        let row = if down { row + 1 } else { row.checked_sub(1)? };
        self.lines.get(row).copied()
    }

    /// the offset `column` graphemes into the line starting at `start`,
    /// or the line's end when it is shorter.
    pub fn column_offset(&self, start: usize, column: usize) -> usize {
        let end = self.line_end(start);
        start
            + self.text[start..end]
                .grapheme_indices(true)
                .nth(column)
                .map_or(end - start, |(i, _)| i)
    }

    /// an offset made safe to slice at: within the text, on a character.
    pub fn clamp_offset(&self, offset: usize) -> usize {
        let mut offset = offset.min(self.text.len());
        while !self.text.is_char_boundary(offset) {
            offset -= 1;
        }
        offset
    }

    // boundaries come from the text next to the offset: segmenting from
    // the far end of a large file cost about 10 ms a keystroke.
    /// the grapheme boundary before `offset`.
    pub fn previous_at(&self, offset: usize) -> usize {
        self.text[..offset]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    /// the grapheme boundary after `offset`.
    pub fn next_at(&self, offset: usize) -> usize {
        self.text[offset..]
            .graphemes(true)
            .next()
            .map_or(offset, |g| offset + g.len())
    }

    /// replaces `range` with `text`, as one edit of the insert block or a
    /// step of its own. returns whether the text changed.
    pub fn splice(&mut self, range: Range<usize>, text: &str) -> bool {
        if self.text[range.clone()] == *text {
            return false;
        }
        self.track_block_insert(&range, text);
        let edit = Edit {
            at: range.start,
            removed: self.text[range.clone()].to_owned(),
            inserted: text.to_owned(),
        };
        self.replace(range, text);
        self.record(Patch { edits: vec![edit] });
        true
    }

    /// generated block edits have no first-row input tracking of their own.
    fn splice_many(&mut self, ranges: &[Range<usize>], text: &str) {
        let edits = ranges
            .iter()
            .filter(|range| self.text[(*range).clone()] != *text)
            .map(|range| Edit {
                at: range.start,
                removed: self.text[range.clone()].to_owned(),
                inserted: text.to_owned(),
            })
            .collect::<Vec<_>>();
        if edits.is_empty() {
            return;
        }
        let patch = Patch { edits };
        let (range, replacement) = patch.replacement(&self.text, false);
        if self.text[range.clone()] == *replacement {
            return;
        }
        self.replace(range, &replacement);
        self.record(patch);
    }

    fn apply_patch(&mut self, patch: &Patch, undo: bool) {
        let (range, text) = patch.replacement(&self.text, undo);
        self.replace(range, &text);
    }

    fn record(&mut self, patch: Patch) {
        if let Some(step) = self.block.as_mut() {
            step.push(patch);
        } else {
            let mut step = Step::at(self.cursor);
            step.push(patch);
            self.commit(step);
        }
    }

    fn track_block_insert(&mut self, range: &Range<usize>, text: &str) {
        let Some(block) = &mut self.block_insert else {
            return;
        };
        if range.start < block.at || range.end > block.end || text.contains(['\r', '\n']) {
            self.block_insert = None;
        } else {
            block.end = block.end - range.len() + text.len();
        }
    }

    fn finish_block_insert(&mut self) {
        let Some(block) = self.block_insert.take() else {
            return;
        };
        let text = self.text[block.at..block.end].to_owned();
        let ranges = block
            .targets
            .into_iter()
            .map(|(row, column)| {
                let at = self.row_start(row) + column;
                at..at
            })
            .collect::<Vec<_>>();
        self.splice_many(&ranges, &text);
    }

    /// replaces text without recording it, keeping line starts in step.
    fn replace(&mut self, range: Range<usize>, text: &str) {
        let first = self.lines.partition_point(|&s| s <= range.start);
        let last = self.lines.partition_point(|&s| s <= range.end);
        let starts: Vec<usize> = text
            .match_indices('\n')
            .map(|(i, _)| range.start + i + 1)
            .collect();
        let after = first + starts.len();
        self.lines.splice(first..last, starts);
        if range.len() != text.len() {
            for start in &mut self.lines[after..] {
                *start = *start - range.len() + text.len();
            }
        }
        self.text.replace_range(range, text);
        self.revision += 1;
    }

    fn commit(&mut self, step: Step) {
        if step.patches.is_empty() || self.cancels(&step) {
            return;
        }
        if self.undo.len() >= HISTORY {
            self.undo.pop_front();
        }
        self.undo.push_back(step);
        self.redo.clear();
    }

    /// no-op patches are dropped before recording; sequential patches can cancel.
    fn cancels(&self, step: &Step) -> bool {
        if step.patches.len() < 2 {
            return false;
        }
        let mut text = self.text.clone();
        for patch in step.patches.iter().rev() {
            let (range, replacement) = patch.replacement(&text, true);
            text.replace_range(range, &replacement);
        }
        text == self.text
    }

    /// runs a normal command's edits as one undo step.
    fn change(&mut self, edit: impl FnOnce(&mut Self)) {
        self.block = Some(Step::at(self.cursor));
        edit(self);
        if let Some(step) = self.block.take() {
            self.commit(step);
        }
    }

    pub fn clamp(&mut self) {
        self.cursor = self.clamp_offset(self.cursor);
    }
    fn clamp_normal(&mut self) {
        self.clamp();
        if !self.insert && self.cursor == self.end() && self.cursor > self.start() {
            self.cursor = self.previous();
        }
    }
    pub fn status(&self) -> &str {
        &self.pending
    }
    pub fn start(&self) -> usize {
        self.line_start(self.cursor)
    }
    pub fn end(&self) -> usize {
        self.line_end(self.cursor)
    }
    fn previous(&self) -> usize {
        self.previous_at(self.cursor)
    }
    fn next(&self) -> usize {
        self.next_at(self.cursor)
    }
    pub fn enter(&mut self) {
        if self.visual.is_some() {
            self.clear_visual();
        }
        if !self.insert {
            self.block = Some(Step::at(self.cursor));
            self.insert = true;
        }
    }
    pub fn escape(&mut self) {
        self.clear_visual();
        self.finish_block_insert();
        let was_insert = self.insert;
        self.insert = false;
        self.pending.clear();
        if let Some(step) = self.block.take() {
            self.commit(step);
        }
        if was_insert && self.cursor > self.start() {
            self.cursor = self.previous();
        }
    }
    pub fn undo(&mut self, redo: bool) {
        self.clear_visual();
        if redo {
            let Some(mut step) = self.redo.pop() else {
                return;
            };
            for patch in &step.patches {
                self.apply_patch(patch, false);
            }
            step.before = std::mem::replace(&mut self.cursor, step.after);
            self.undo.push_back(step);
        } else {
            let Some(mut step) = self.undo.pop_back() else {
                return;
            };
            for patch in step.patches.iter().rev() {
                self.apply_patch(patch, true);
            }
            step.after = std::mem::replace(&mut self.cursor, step.before);
            self.redo.push(step);
        }
        self.clamp();
    }
    /// moves to the start of a line, counted from 1.
    pub fn goto(&mut self, line: usize) {
        self.cursor = self.row_start(line.saturating_sub(1).min(self.rows() - 1));
    }
    /// moves to a row while retaining the motion's preferred column.
    pub fn move_to_row(&mut self, row: usize) {
        let block = self.visual_mode() == Some(VisualMode::Block);
        let column = if block {
            self.display_column(self.cursor)
        } else {
            self.text[self.start()..self.cursor].graphemes(true).count()
        };
        let column = *self.goal.get_or_insert(column);
        let row = row.min(self.rows() - 1);
        self.cursor = if block {
            self.block_range(row, column, column + 1).start
        } else {
            self.column_offset(self.row_start(row), column)
        };
        self.clamp_normal();
    }

    fn vertical(&mut self, down: bool) {
        if let Some(start) = self.adjacent(self.cursor, down) {
            self.move_to_row(self.row(start));
        }
    }
    // words are searched from the cursor outward, not collected for the
    // whole file on each press.
    fn word(&mut self, back: bool) {
        let cursor = self.cursor;
        self.cursor = if back {
            word_back(&self.text, cursor)
        } else {
            // a newline always bounds words, so segmenting from the line's
            // start agrees with segmenting the whole text.
            let start = self.text[..cursor].rfind('\n').map_or(0, |i| i + 1);
            self.text[start..]
                .split_word_bound_indices()
                .find(|(i, s)| start + i > cursor && !s.trim().is_empty())
                .map_or(self.text.len(), |(i, _)| start + i)
        };
    }
    fn delete_line(&mut self) {
        let row = self.row(self.cursor);
        let range = match self.lines.get(row + 1) {
            Some(&next) => self.lines[row]..next,
            // the last line takes the line ending before it.
            None if row > 0 => self.row_end(row - 1)..self.text.len(),
            None => 0..self.text.len(),
        };
        self.cursor = range.start;
        self.splice(range, "");
    }
    fn prefix(&mut self, key: &str) {
        let pending = std::mem::take(&mut self.pending);
        match (pending.as_str(), key) {
            ("g", "g") => self.cursor = 0,
            ("d", "d") => self.change(Self::delete_line),
            _ => {}
        }
    }
    fn ex(&mut self, key: &str) -> bool {
        match key {
            "enter" => {
                let save = self.pending == ":w";
                self.pending.clear();
                save
            }
            "backspace" => {
                self.pending.pop();
                false
            }
            _ => {
                if self.pending.len() < 128 {
                    self.pending.push_str(key);
                }
                false
            }
        }
    }
    /// returns true only for the supported write command.
    pub fn command(&mut self, key: &str) -> bool {
        self.clamp();
        if key == "escape" {
            self.escape();
            return false;
        }
        if self.visual_command(key) {
            self.clamp_normal();
            return false;
        }
        if !matches!(key, "j" | "k") {
            self.goal = None;
        }
        if self.pending.starts_with(':') {
            return self.ex(key);
        }
        if !self.pending.is_empty() {
            self.prefix(key);
            self.clamp_normal();
            return false;
        }
        match key {
            "v" => self.toggle_visual(VisualMode::Character),
            "V" => self.toggle_visual(VisualMode::Line),
            "ctrl-v" => self.toggle_visual(VisualMode::Block),
            "enter" => self.clear_visual(),
            "h" => self.cursor = self.previous().max(self.start()),
            "l" => self.cursor = self.next().min(self.end()),
            "j" => self.vertical(true),
            "k" => self.vertical(false),
            "0" => self.cursor = self.start(),
            "$" => self.cursor = self.end(),
            "w" => self.word(false),
            "b" => self.word(true),
            "G" => self.cursor = self.row_start(self.rows() - 1),
            "g" | "d" => self.pending = key.into(),
            "i" => self.enter(),
            "a" => {
                self.cursor = self.next().min(self.end());
                self.enter();
            }
            "o" | "O" => {
                self.enter();
                let at = if key == "o" { self.end() } else { self.start() };
                self.splice(at..at, self.newline);
                self.cursor = if key == "o" {
                    at + self.newline.len()
                } else {
                    at
                };
            }
            "x" => self.change(|b| {
                let end = b.next().min(b.end());
                b.splice(b.cursor..end, "");
            }),
            "u" => self.undo(false),
            "ctrl-r" => self.undo(true),
            ":" => self.pending = ":".into(),
            _ => self.pending.clear(),
        }
        self.clamp_normal();
        false
    }
}

/// The start of the word before `cursor`, segmenting whole lines from
/// the cursor's line back, as a whole-text scan would.
fn word_back(text: &str, cursor: usize) -> usize {
    let mut limit = cursor;
    loop {
        let start = text[..limit].rfind('\n').map_or(0, |i| i + 1);
        let end = text[limit..].find('\n').map_or(text.len(), |i| limit + i);
        let found = text[start..end]
            .split_word_bound_indices()
            .rev()
            .map(|(i, s)| (start + i, s))
            .find(|(i, s)| *i < cursor && !s.trim().is_empty());
        if let Some((i, _)) = found {
            return i;
        }
        if start == 0 {
            return 0;
        }
        limit = start - 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn word_moves_match_a_whole_text_scan() {
        let text = "fn main() {\n    let x_1 = foo.bar(\"e\u{301}\", 42);  // ok\n}";
        let starts: Vec<usize> = text
            .split_word_bound_indices()
            .filter(|(_, s)| !s.trim().is_empty())
            .map(|(i, _)| i)
            .collect();
        for (cursor, _) in text.char_indices().chain([(text.len(), ' ')]) {
            for back in [false, true] {
                let want = if back {
                    starts
                        .iter()
                        .rev()
                        .find(|i| **i < cursor)
                        .copied()
                        .unwrap_or(0)
                } else {
                    starts
                        .iter()
                        .find(|i| **i > cursor)
                        .copied()
                        .unwrap_or(text.len())
                };
                let mut b = Buffer::new(text.into());
                b.cursor = cursor;
                b.word(back);
                assert_eq!(b.cursor, want, "cursor {cursor} back {back}");
            }
        }
    }
    #[test]
    fn insert_block_is_one_undo() {
        let mut b = Buffer::new("hello".into());
        b.command("i");
        b.splice(0..0, "new ");
        b.cursor = 4;
        b.escape();
        b.command("u");
        assert_eq!(b.text, "hello");
        b.command("ctrl-r");
        assert_eq!(b.text, "new hello");
    }
    #[test]
    fn unicode_and_line_delete() {
        let mut b = Buffer::new("e\u{301}😀\nshort".into());
        b.command("l");
        assert_eq!(b.cursor, 3);
        b.command("x");
        assert_eq!(b.text, "e\u{301}\nshort");
        b.command("d");
        b.command("d");
        assert_eq!(b.text, "short");
        b.command("u");
        assert_eq!(b.text, "e\u{301}\nshort");
    }
    #[test]
    fn open_above_undo_includes_newline() {
        let mut b = Buffer::new("abc".into());
        b.command("O");
        b.splice(0..0, "new");
        b.escape();
        b.command("u");
        assert_eq!(b.text, "abc");
    }
    #[test]
    fn only_write_command_saves() {
        let mut b = Buffer::default();
        assert!(!b.command(":"));
        b.command("w");
        assert!(b.command("enter"));
    }
}

#[cfg(test)]
mod regression {
    use super::*;
    #[test]
    fn requested_line_clamps_to_last_line() {
        let mut buffer = Buffer::new("first\nlast".into());
        buffer.goto(999);
        assert_eq!(buffer.cursor, 6);
    }
}

#[cfg(test)]
mod normal_edges {
    use super::*;
    #[test]
    fn dollar_targets_last_grapheme_and_escape_is_idempotent() {
        let mut b = Buffer::new("a😀\nnext".into());
        b.command("$");
        assert_eq!(b.cursor, 1);
        b.escape();
        assert_eq!(b.cursor, 1);
        b.command("x");
        assert_eq!(b.text, "a\nnext");
    }
}

#[cfg(test)]
mod motion_tests {
    use super::*;
    #[test]
    fn vertical_motion_keeps_goal_column_across_short_lines() {
        let mut b = Buffer::new("abcd\nx\nabcdef".into());
        b.command("$");
        b.command("j");
        b.command("j");
        assert_eq!(b.cursor, 10);
    }
    #[test]
    fn invalid_prefix_does_not_leak_into_later_commands() {
        let mut b = Buffer::new("abc\ndef".into());
        b.command("G");
        b.command("g");
        b.command("h");
        b.command("g");
        assert_eq!(b.cursor, 4);
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;

    fn starts(text: &str) -> Vec<usize> {
        Buffer::new(text.into()).lines
    }

    #[test]
    fn line_starts_follow_every_edit_and_undo() {
        let mut b = Buffer::new("one\ntwo\r\nthree\n".into());
        let edits: [(Range<usize>, &str); 5] = [
            (0..0, "zero\n"),
            (6..12, ""),
            (2..2, "a\nb\nc"),
            (0..3, "\r\n"),
            (5..9, "x"),
        ];
        let mut texts = vec![b.text.clone()];
        for (range, text) in edits {
            b.change(|b| {
                b.splice(range, text);
            });
            assert_eq!(b.lines, starts(&b.text), "after {text:?}");
            texts.push(b.text.clone());
        }
        texts.pop();
        while let Some(want) = texts.pop() {
            b.undo(false);
            assert_eq!(b.text, want);
            assert_eq!(b.lines, starts(&b.text));
        }
    }

    #[test]
    fn a_typed_block_keeps_one_edit_of_what_it_typed() {
        let text = "x".repeat(1 << 20);
        let mut b = Buffer::new(text.clone());
        b.cursor = 10;
        b.enter();
        for i in 0..50 {
            b.splice(10 + i..10 + i, "ab");
            b.splice(11 + i..12 + i, "");
        }
        b.escape();
        let step = b.undo.back().unwrap();
        assert_eq!(step.patches.len(), 1);
        assert_eq!(step.patches[0].edits.len(), 1);
        assert_eq!(step.patches[0].edits[0].inserted, "a".repeat(50));
        b.undo(false);
        assert_eq!(b.text, text);
        // a deleted line keeps only that line.
        b.change(Buffer::delete_line);
        assert_eq!(
            b.undo.back().unwrap().patches[0].edits[0].removed.len(),
            1 << 20
        );
        b.undo(false);
        b.command("x");
        assert_eq!(b.undo.back().unwrap().patches[0].edits[0].removed, "x");
    }

    #[test]
    fn a_block_that_cancels_out_keeps_redo() {
        let mut b = Buffer::new("abc".into());
        b.command("x");
        b.command("u");
        b.command("i");
        b.splice(0..0, "x");
        b.splice(4..4, "y");
        b.splice(0..1, "");
        b.splice(3..4, "");
        b.escape();
        assert_eq!(b.undo.len(), 0);
        b.command("ctrl-r");
        assert_eq!(b.text, "bc");
    }

    #[test]
    fn typing_and_erasing_records_nothing() {
        let mut b = Buffer::new("abc".into());
        b.command("a");
        b.splice(1..1, "z");
        b.splice(1..2, "");
        b.escape();
        assert!(b.undo.is_empty());
    }

    #[test]
    fn redo_returns_the_cursor_undo_left() {
        let mut b = Buffer::new("one\ntwo".into());
        b.command("j");
        b.command("x");
        assert_eq!(b.text, "one\nwo");
        b.command("u");
        assert_eq!((b.text.as_str(), b.cursor), ("one\ntwo", 4));
        b.command("g");
        b.command("g");
        assert_eq!(b.cursor, 0);
        b.command("ctrl-r");
        assert_eq!((b.text.as_str(), b.cursor), ("one\nwo", 4));
    }

    #[test]
    fn crlf_lines_end_before_the_carriage_return() {
        let mut b = Buffer::new("ab\r\ncd\r\n".into());
        assert_eq!(b.newline(), "\r\n");
        assert_eq!((b.row_end(0), b.row_end(1), b.row_end(2)), (2, 6, 8));
        b.command("$");
        assert_eq!(b.cursor, 1);
        b.command("j");
        assert_eq!(b.cursor, 5);
        b.command("o");
        b.splice(b.cursor..b.cursor, "ef");
        b.escape();
        assert_eq!(b.text, "ab\r\ncd\r\nef\r\n");
        b.command("d");
        b.command("d");
        assert_eq!(b.text, "ab\r\ncd\r\n");
        b.command("G");
        b.command("d");
        b.command("d");
        assert_eq!(b.text, "ab\r\ncd");
        assert_eq!(Buffer::new("a\nb\r\n".into()).newline(), "\n");
    }
}

#[cfg(test)]
mod visual_tests {
    use super::*;

    #[test]
    fn character_selection_is_inclusive_and_reversible() {
        let mut b = Buffer::new("e\u{301}😀\r\nxy".into());
        b.command("l");
        b.command("v");
        b.command("h");
        assert_eq!(b.visual_mode(), Some(VisualMode::Character));
        assert_eq!(b.visual_ranges(), vec![0..7]);
        assert_eq!(b.visual_text().as_deref(), Some("e\u{301}😀"));
        b.command("d");
        assert_eq!(b.text(), "\r\nxy");
        b.command("u");
        assert_eq!(b.text(), "e\u{301}😀\r\nxy");
    }

    #[test]
    fn line_selection_yank_and_change() {
        let mut b = Buffer::new("ab\r\ncd\r\nef".into());
        b.command("V");
        b.command("j");
        assert_eq!(b.visual_text().as_deref(), Some("ab\r\ncd\r\n"));
        b.command("y");
        assert_eq!(b.visual_mode(), None);
        assert!(b.undo.is_empty());
        b.command("V");
        b.command("c");
        assert!(b.insert);
        b.splice(b.cursor..b.cursor, "new");
        b.escape();
        b.command("u");
        assert_eq!(b.text(), "ab\r\ncd\r\nef");
    }

    #[test]
    fn block_keeps_column_across_short_and_empty_rows() {
        let mut b = Buffer::new("abcd\nx\n\nabcdef".into());
        b.command("$");
        b.command("ctrl-v");
        for _ in 0..3 {
            b.command("j");
        }
        assert_eq!(b.cursor, 11);
        assert_eq!(b.visual_text().as_deref(), Some("d\n\n\nd"));
        b.command("x");
        assert_eq!(b.text(), "abc\nx\n\nabcef");
        b.command("u");
        assert_eq!(b.text(), "abcd\nx\n\nabcdef");
    }

    #[test]
    fn block_tabs_use_four_column_stops() {
        let mut b = Buffer::new("abcd\n\txy".into());
        b.command("l");
        b.command("ctrl-v");
        b.command("j");
        assert_eq!(b.visual_text().as_deref(), Some("b\n\t"));
        b.escape();
        assert_eq!(b.visual_text(), None);
        b.command("v");
        b.enter();
        assert_eq!(b.visual_mode(), None);
    }
}

#[cfg(test)]
mod visual_short_row_tests {
    use super::*;

    #[test]
    fn deleting_on_short_row_keeps_the_block_goal() {
        let mut b = Buffer::new("abcd\nx".into());
        b.command("$");
        b.command("ctrl-v");
        b.command("j");
        assert_eq!(b.visual_text().as_deref(), Some("d\n"));
        b.command("d");
        assert_eq!(b.text(), "abc\nx");
    }
}

#[cfg(test)]
mod visual_motion_tests {
    use super::*;

    #[test]
    fn reversed_block_and_line_ranges_stay_in_document_order() {
        let mut b = Buffer::new("abcd\r\nx\r\nefgh".into());
        b.command("G");
        b.command("$");
        b.command("ctrl-v");
        b.command("g");
        b.command("g");
        assert_eq!(b.visual_text().as_deref(), Some("abcd\nx\nefgh"));
        b.command("V");
        assert_eq!(b.visual_ranges(), vec![0..13]);
        b.command("v");
        b.command("w");
        b.command("b");
        assert_eq!(b.visual_mode(), Some(VisualMode::Character));
        b.command("escape");
        assert_eq!(b.visual_ranges(), Vec::<Range<usize>>::new());
    }

    #[test]
    fn empty_character_selection_and_last_line_keep_crlf_whole() {
        let mut b = Buffer::new("ab\r\n\r\nz".into());
        b.command("j");
        b.command("v");
        assert_eq!(b.visual_text().as_deref(), Some("\r\n"));
        b.command("x");
        assert_eq!(b.text(), "ab\r\nz");
        b.command("u");
        b.command("G");
        b.command("V");
        b.command("d");
        assert_eq!(b.text(), "ab\r\n");
        b.command("u");
        assert_eq!(b.text(), "ab\r\n\r\nz");
    }
}

#[cfg(test)]
mod review_regressions {
    use super::*;

    #[test]
    fn line_change_preserves_separator() {
        for newline in ["\n", "\r\n"] {
            let original = format!("one{newline}two");
            let mut b = Buffer::new(original.clone());
            b.command("V");
            b.command("c");
            b.splice(b.cursor..b.cursor, "new");
            b.cursor += 3;
            b.escape();
            assert_eq!(b.text(), format!("new{newline}two"));
            b.undo(false);
            assert_eq!(b.text(), original);
        }
    }

    #[test]
    fn block_change_replicates_and_undoes_together() {
        let original = "abcd\nx\n\nabcd";
        let mut b = Buffer::new(original.into());
        b.command("l");
        b.command("ctrl-v");
        for _ in 0..3 {
            b.command("j");
        }
        b.command("c");
        b.enter();
        b.splice(b.cursor..b.cursor, "NEW");
        b.cursor += 3;
        b.splice(b.cursor - 1..b.cursor, "!");
        b.escape();
        assert_eq!(b.text(), "aNE!cd\nx\n\naNE!cd");
        b.undo(false);
        assert_eq!(b.text(), original);
        b.undo(true);
        assert_eq!(b.text(), "aNE!cd\nx\n\naNE!cd");
    }

    #[test]
    fn last_line_visual_delete_takes_previous_separator() {
        for newline in ["\n", "\r\n"] {
            for key in ["d", "x"] {
                let mut b = Buffer::new(format!("one{newline}two"));
                b.command("G");
                b.command("V");
                assert_eq!(b.visual_text().as_deref(), Some("two"));
                b.command(key);
                assert_eq!(b.text(), "one");
                b.undo(false);
                assert_eq!(b.text(), format!("one{newline}two"));
            }
        }
    }
}

#[cfg(test)]
mod review_viewport_tests {
    use super::*;

    #[test]
    fn viewport_ranges_clip_every_visual_mode() {
        for mode in ["v", "V", "ctrl-v"] {
            let mut b = Buffer::new("abc\ndef\nghi\njkl".into());
            b.command(mode);
            b.command("G");
            let ranges = b.visual_ranges_for_rows(1..2);
            assert_eq!(
                ranges,
                if mode == "ctrl-v" {
                    std::iter::once(4..5).collect::<Vec<_>>()
                } else {
                    std::iter::once(4..8).collect::<Vec<_>>()
                }
            );
            assert_eq!(b.visual_ranges_for_rows(4..99), Vec::<Range<usize>>::new());
        }
    }

    #[test]
    fn empty_selection_can_change_without_panicking() {
        for text in ["", "one\n"] {
            for mode in ["v", "V", "ctrl-v"] {
                let mut b = Buffer::new(text.into());
                b.command("G");
                b.command(mode);
                b.command("c");
                b.escape();
                assert_eq!(b.text(), text);
            }
        }
    }

    #[test]
    fn unsupported_block_edits_cancel_replication_but_keep_one_undo() {
        for multiline in [false, true] {
            let mut b = Buffer::new("abc\nabc".into());
            b.command("ctrl-v");
            b.command("j");
            b.command("c");
            if multiline {
                b.splice(0..0, "X\nY");
            } else {
                b.splice(1..1, "X");
            }
            b.escape();
            assert_eq!(b.text(), if multiline { "X\nYbc\nbc" } else { "bXc\nbc" });
            b.undo(false);
            assert_eq!(b.text(), "abc\nabc");
        }
    }
}

#[cfg(test)]
#[path = "buffer/batch_tests.rs"]
mod batch_tests;
