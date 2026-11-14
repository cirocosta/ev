use std::borrow::Cow;
use std::collections::VecDeque;
use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use super::{FileEditorEvent, graphemes::graphemes};

#[path = "buffer/commands.rs"]
mod commands;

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
        let last = self.edits.last().unwrap();
        let mut capacity = last.at + last.removed.len() - start;
        if !undo {
            let removed: usize = self.edits.iter().map(|edit| edit.removed.len()).sum();
            let inserted: usize = self.edits.iter().map(|edit| edit.inserted.len()).sum();
            capacity = capacity - removed + inserted;
        }
        let mut replacement = String::with_capacity(capacity);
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
    /// the display columns the anchor covers; a tab covers several.
    columns: Range<usize>,
}

struct BlockInsert {
    at: usize,
    end: usize,
    targets: Vec<(usize, usize)>,
}

pub struct Buffer {
    text: String,
    syntax_changes: Option<super::highlighting::Changes>,
    /// the rows edits changed since the soft-wrap cache last took them,
    /// in current row numbers.
    edited_rows: Option<Range<usize>>,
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
    yanked: Option<String>,
    /// the column a run of vertical moves aims for: a display column in
    /// block mode, which also keeps it for painting, else graphemes.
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
            syntax_changes: None,
            edited_rows: None,
            lines,
            newline: if crlf { "\r\n" } else { "\n" },
            revision: 0,
            cursor: 0,
            insert: false,
            undo: VecDeque::new(),
            redo: Vec::new(),
            block: None,
            pending: String::new(),
            yanked: None,
            goal: None,
            visual: None,
            block_insert: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub(super) fn track_syntax(&mut self, enabled: bool) {
        self.syntax_changes = enabled.then(super::highlighting::Changes::default);
    }

    pub(super) fn take_syntax_changes(&mut self) -> super::highlighting::Changes {
        self.syntax_changes
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    /// the rows edited since the last call: a row past the range keeps
    /// its text and its number.
    pub(super) fn take_edited_rows(&mut self) -> Option<Range<usize>> {
        self.edited_rows.take()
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
                let columns = self.block_columns(v);
                (self.row(first).max(rows.start)..(self.row(last) + 1).min(rows.end))
                    .map(|row| self.block_range(row, columns.start, columns.end))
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
        graphemes(&self.text[self.line_start(offset)..offset])
            .fold(0, |col, (_, g)| col + Self::column_width(g, col))
    }

    pub(super) fn column_width(grapheme: &str, column: usize) -> usize {
        if grapheme == "\t" { 4 - column % 4 } else { 1 }
    }

    /// the display columns a block selection spans.
    fn block_columns(&self, v: &Visual) -> Range<usize> {
        let column = self
            .goal
            .unwrap_or_else(|| self.display_column(self.cursor));
        v.columns.start.min(column)..v.columns.end.max(column + 1)
    }

    /// the display columns the grapheme at `offset` covers.
    fn columns_at(&self, offset: usize) -> Range<usize> {
        let column = self.display_column(offset);
        let tab = self.text[offset..].starts_with('\t');
        column
            ..column
                + if tab {
                    Self::column_width("\t", column)
                } else {
                    1
                }
    }

    /// moves the cursor outside a vim motion, which ends any goal column.
    pub fn set_cursor(&mut self, offset: usize) {
        self.cursor = offset;
        self.goal = None;
        self.keep_block_column();
    }

    /// block selections paint every frame: measure the cursor's display
    /// column once per move, not once per frame.
    fn keep_block_column(&mut self) {
        if self.goal.is_none() && self.visual_mode() == Some(VisualMode::Block) {
            self.goal = Some(self.display_column(self.cursor));
        }
    }

    fn block_range(&self, row: usize, left: usize, right: usize) -> Range<usize> {
        let start = self.row_start(row);
        let end = self.row_end(row);
        let mut range = end..end;
        let mut column = 0;
        for (i, g) in graphemes(&self.text[start..end]) {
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
                columns: self.columns_at(self.cursor),
            });
        }
    }

    /// whether `key` acts on the visual selection.
    pub fn is_visual_command(&self, key: &str) -> bool {
        self.visual.is_some()
            && self.pending.is_empty()
            && matches!(key, "d" | "x" | "y" | "c" | "s" | "u" | "U" | "gq" | "J")
    }

    fn visual_command(&mut self, key: &str) -> bool {
        if !self.is_visual_command(key) {
            return false;
        }
        if key == "J" {
            let visual = self.visual.as_ref().unwrap();
            let first = self.row(visual.anchor.min(self.cursor));
            let last = self.row(visual.anchor.max(self.cursor));
            self.clear_visual();
            self.join_lines(first, last);
            return true;
        }
        if key == "gq" {
            self.visual_reflow();
            return true;
        }
        if matches!(key, "u" | "U") {
            self.visual_case(key == "U");
            return true;
        }
        let key = if key == "s" { "c" } else { key };
        let Some(v) = self.visual.as_ref() else {
            return false;
        };
        let (mode, anchor, left) = (v.mode, v.anchor, self.block_columns(v).start);
        let block_change = mode == VisualMode::Block && key == "c";
        self.yanked = self.visual_text();
        let mut ranges = self.visual_ranges();
        // a block change skips rows that end before the block starts. the
        // rows it skips lose nothing, so the first one it reaches keeps its
        // offset through the deletion.
        let reached: Vec<_> = ranges
            .iter()
            .filter(|r| !block_change || !r.is_empty() || self.display_column(r.start) == left)
            .cloned()
            .collect();
        let start = reached.first().unwrap_or(&ranges[0]).start;
        self.clear_visual();
        // like vim, the cursor goes to the start of the selection, which
        // is also where undo puts it back.
        self.cursor = match mode {
            VisualMode::Block => start,
            _ => anchor.min(self.cursor),
        };
        if key == "y" {
            return true;
        }
        let targets = match (mode, key) {
            (VisualMode::Block, "c") => reached
                .iter()
                .skip(1)
                .map(|r| (self.row(r.start), r.start - self.line_start(r.start)))
                .collect(),
            (VisualMode::Line, _) => {
                self.line_edit_range(&mut ranges[0], key);
                Vec::new()
            }
            _ => Vec::new(),
        };
        self.enter();
        self.splice_many(&ranges, "");
        self.cursor = if mode == VisualMode::Line {
            ranges[0].start
        } else {
            start
        };
        if block_change {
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

    fn join_lines(&mut self, first: usize, last: usize) {
        if first == last {
            return;
        }
        let start = self.row_start(first);
        let join = self.row_end(first);
        let end = self.row_end(last);
        let mut joined = self.text[start..join].to_owned();
        for row in first + 1..=last {
            let content = self.text[self.row_start(row)..self.row_end(row)]
                .trim_start_matches(char::is_whitespace);
            if !content.is_empty()
                && joined
                    .chars()
                    .next_back()
                    .is_some_and(|c| !c.is_whitespace())
            {
                joined.push(' ');
            }
            joined.push_str(content);
        }
        // removing a newline can merge graphemes across the join boundary.
        let cursor = start
            + graphemes(&joined)
                .take_while(|(offset, _)| *offset <= join - start)
                .last()
                .map_or(0, |(offset, _)| offset);
        self.change(|b| {
            b.splice(start..end, &joined);
            b.cursor = cursor;
        });
    }

    fn visual_reflow(&mut self) {
        let Some(visual) = &self.visual else {
            return;
        };
        // every visual mode formats complete touched rows, never block fragments.
        let first = self.row(visual.anchor.min(self.cursor));
        let last = self.row(visual.anchor.max(self.cursor));
        let start = self.row_start(first);
        let end = self.lines.get(last + 1).copied().unwrap_or(self.text.len());
        let mut formatted = String::new();
        let mut row = first;
        while row <= last {
            let paragraph_start = self.row_start(row);
            let line = &self.text[paragraph_start..self.row_end(row)];
            let content = line.trim_start_matches(char::is_whitespace);
            if content.is_empty() {
                let next = self.lines.get(row + 1).copied().unwrap_or(self.text.len());
                formatted.push_str(&self.text[paragraph_start..next]);
                row += 1;
                continue;
            }
            let indent = &line[..line.len() - content.len()];
            let indent_width =
                graphemes(indent).fold(0, |column, (_, g)| column + Self::column_width(g, column));
            // indentation changes conservatively separate paragraphs.
            while row < last {
                let next = &self.text[self.row_start(row + 1)..self.row_end(row + 1)];
                let content = next.trim_start_matches(char::is_whitespace);
                if content.is_empty() || &next[..next.len() - content.len()] != indent {
                    break;
                }
                row += 1;
            }
            let mut column = indent_width;
            let mut has_word = false;
            formatted.push_str(indent);
            for word in self.text[paragraph_start..self.row_end(row)].split_whitespace() {
                let width = graphemes(word).count();
                if has_word && column + 1 + width > 80 {
                    formatted.push_str(self.newline);
                    formatted.push_str(indent);
                    column = indent_width;
                    has_word = false;
                }
                if has_word {
                    formatted.push(' ');
                    column += 1;
                }
                formatted.push_str(word);
                column += width;
                has_word = true;
            }
            // retain the paragraph's final separator, including unterminated EOF.
            let next = self.lines.get(row + 1).copied().unwrap_or(self.text.len());
            formatted.push_str(&self.text[self.row_end(row)..next]);
            row += 1;
        }
        self.clear_visual();
        self.cursor = start;
        self.change(|b| {
            b.splice(start..end, &formatted);
        });
    }

    fn visual_case(&mut self, uppercase: bool) {
        let ranges = self.visual_ranges();
        let first = ranges.first().map_or(self.cursor, |range| range.start);
        let edits = ranges
            .into_iter()
            .filter_map(|range| {
                let removed = &self.text[range.clone()];
                let inserted = if uppercase {
                    removed.to_uppercase()
                } else {
                    removed.to_lowercase()
                };
                (inserted != removed).then(|| Edit {
                    at: range.start,
                    removed: removed.to_owned(),
                    inserted,
                })
            })
            .collect::<Vec<_>>();
        self.clear_visual();
        self.cursor = first;
        if edits.is_empty() {
            return;
        }
        let patch = Patch { edits };
        self.change(|b| {
            let (range, replacement) = patch.replacement(&b.text, false);
            b.replace(range, &replacement);
            b.record(patch);
        });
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
            + graphemes(&self.text[start..end])
                .nth(column)
                .map_or(end - start, |(i, _)| i)
    }

    /// an offset made safe to slice at: within the text, on a character.
    pub fn clamp_offset(&self, offset: usize) -> usize {
        self.text.floor_char_boundary(offset)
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
        if let Some(changes) = &mut self.syntax_changes {
            changes.push(range.clone(), text);
        }
        let first = self.lines.partition_point(|&s| s <= range.start);
        let last = self.lines.partition_point(|&s| s <= range.end);
        let starts: Vec<usize> = text
            .match_indices('\n')
            .map(|(i, _)| range.start + i + 1)
            .collect();
        let after = first + starts.len();
        // an edit that adds or joins lines renumbers every row after it.
        let end = if after == last { after } else { usize::MAX };
        self.edited_rows = Some(match self.edited_rows.take() {
            Some(rows) if end == usize::MAX => rows.start.min(first - 1)..end,
            Some(rows) => rows.start.min(first - 1)..rows.end.max(end),
            None => first - 1..end,
        });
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
        // a step that changes the text's length cannot cancel: most do,
        // and this spares a copy of the whole text for each of them.
        let (removed, inserted) = step.patches.iter().flat_map(|patch| &patch.edits).fold(
            (0, 0),
            |(removed, inserted), edit| {
                (removed + edit.removed.len(), inserted + edit.inserted.len())
            },
        );
        if removed != inserted {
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
            graphemes(&self.text[self.start()..self.cursor]).count()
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
    fn ex(&mut self, key: &str) -> Option<FileEditorEvent> {
        match key {
            "enter" => {
                let command = match self.pending.as_str() {
                    ":w" => Some(FileEditorEvent::Save),
                    ":q" | ":quit" => Some(FileEditorEvent::Quit),
                    ":wq" | ":wq!" | ":x" | ":exit" => Some(FileEditorEvent::SaveAndQuit),
                    ":q!" | ":quit!" => Some(FileEditorEvent::ForceQuit),
                    _ => None,
                };
                self.pending.clear();
                command
            }
            "backspace" => {
                self.pending.pop();
                None
            }
            _ => {
                if self.pending.len() < 128 {
                    self.pending.push_str(key);
                }
                None
            }
        }
    }
    /// returns an intent for normal Enter or a supported ex command.
    pub fn command(&mut self, key: &str) -> Option<FileEditorEvent> {
        self.clamp();
        if key == "escape" {
            self.escape();
            return None;
        }
        if self.pending.starts_with(':') {
            return self.ex(key);
        }
        if key == "enter" && !self.insert && self.visual.is_none() && self.pending.is_empty() {
            return Some(FileEditorEvent::Save);
        }
        self.dispatch(key);
        self.clamp_normal();
        self.keep_block_column();
        None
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
        assert_eq!(b.command(":"), None);
        b.command("w");
        assert_eq!(b.command("enter"), Some(FileEditorEvent::Save));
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
    #[test]
    fn lines_have_edges() {
        let text = "fix the  tests\nthen push";
        let b = Buffer::new(text.into());
        assert_eq!(b.line_start(17), 15);
        assert_eq!(b.line_end(2), 14);
        assert_eq!(b.line_end(17), text.len());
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
        b.command("d");
        b.command("d");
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
#[path = "buffer/visual_tests.rs"]
mod visual_tests;

#[cfg(test)]
#[path = "buffer/batch_tests.rs"]
mod batch_tests;

#[cfg(test)]
#[path = "buffer/command_tests.rs"]
mod command_tests;
