//! UTF-8 composer editing. Network completions never own the draft.
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation as _};
use unicode_width::UnicodeWidthStr as _;

#[derive(Clone, Debug)]
pub(super) enum Recovery {
    Input(String),
    Shell(String),
    Reply(std::sync::Weak<ev_protocol::Answer>),
}

#[derive(Clone, Debug, Default)]
pub(super) struct Draft {
    text: String,
    cursor: usize,
    // vertical motion through a short line keeps the original column.
    preferred_column: Option<usize>,
    // caret movement keeps the recovery. editing the text makes it the user's.
    pub(super) recovery: Option<Recovery>,
    pub(super) shell_painted: bool,
    pub(super) attachments: Vec<ev_protocol::Attachment>,
    pub(super) goal_target: Option<std::sync::Arc<super::history::GoalTarget>>,
}

impl std::ops::Deref for Draft {
    type Target = str;
    fn deref(&self) -> &str {
        &self.text
    }
}

struct DraftView {
    text: String,
    after: usize,
    before_hidden: bool,
    after_hidden: bool,
}

impl Draft {
    pub(super) fn at_end(&self) -> bool {
        self.cursor == self.text.len()
    }

    pub(super) fn excerpt(text: &str, at: usize) -> Self {
        let (window, cursor) = render_window(text, at, WINDOW_SIDE_BYTES);
        Self {
            text: text[window].to_owned(),
            cursor,
            preferred_column: None,
            recovery: None,
            shell_painted: false,
            attachments: Vec::new(),
            goal_target: None,
        }
    }
    pub fn clear(&mut self) {
        self.recovery = None;
        self.shell_painted = false;
        self.goal_target = None;
        self.preferred_column = None;
        self.text.clear();
        self.attachments.clear();
        self.cursor = 0;
    }
    pub fn set(&mut self, text: &str) {
        self.recovery = None;
        self.shell_painted = false;
        self.goal_target = None;
        self.preferred_column = None;
        self.attachments.clear();
        text.clone_into(&mut self.text);
        self.cursor = self.text.len();
    }
    pub fn insert(&mut self, text: &str) {
        if text.contains('\r') {
            self.insert_exact(&text.replace("\r\n", "\n").replace('\r', "\n"));
        } else {
            self.insert_exact(text);
        }
    }
    fn insert_exact(&mut self, text: &str) {
        if !text.is_empty() {
            self.recovery = None;
            self.shell_painted = false;
            self.preferred_column = None;
        }
        self.text.insert_str(self.cursor, text);
        self.cursor = self.at_or_after(self.cursor + text.len());
    }
    fn boundary(&self, at: usize) -> GraphemeCursor {
        GraphemeCursor::new(at, self.text.len(), true)
    }
    fn at_or_after(&self, at: usize) -> usize {
        // adjacent characters can form one cluster across an insertion or deletion.
        let mut cursor = self.boundary(at);
        if cursor.is_boundary(&self.text, 0).expect("complete draft") {
            at
        } else {
            cursor
                .next_boundary(&self.text, 0)
                .expect("complete draft")
                .unwrap_or(self.text.len())
        }
    }
    fn previous(&self) -> usize {
        self.boundary(self.cursor)
            .prev_boundary(&self.text, 0)
            .expect("complete draft")
            .unwrap_or(0)
    }
    fn next(&self) -> usize {
        self.boundary(self.cursor)
            .next_boundary(&self.text, 0)
            .expect("complete draft")
            .unwrap_or(self.text.len())
    }
    fn backspace_start(&self) -> usize {
        // Thai vowels and tone marks can be corrected individually.
        match self.text[..self.cursor].char_indices().next_back() {
            Some((at, '\u{0e31}' | '\u{0e33}'..='\u{0e3a}' | '\u{0e47}'..='\u{0e4e}')) => at,
            _ => self.previous(),
        }
    }
    fn line_start(&self) -> usize {
        self.text[..self.cursor].rfind('\n').map_or(0, |at| at + 1)
    }
    fn line_end(&self) -> usize {
        let Some(offset) = self.text[self.cursor..].find('\n') else {
            return self.text.len();
        };
        let at = self.cursor + offset;
        at - usize::from(self.text[..at].ends_with('\r'))
    }
    fn move_line(&mut self, previous: bool) {
        let start = if previous {
            let Some(lf) = self.text[..self.cursor].rfind('\n') else {
                return;
            };
            self.text[..lf].rfind('\n').map_or(0, |at| at + 1)
        } else {
            let Some(offset) = self.text[self.cursor..].find('\n') else {
                return;
            };
            self.cursor + offset + 1
        };

        let column = self.preferred_column.unwrap_or_else(|| {
            let line = &self.text[self.line_start()..self.cursor];
            if printable_ascii(line.as_bytes()) {
                line.len()
            } else {
                line.graphemes(true).map(logical_width).sum()
            }
        });
        self.preferred_column = Some(column);
        let destination = &self.text[start..];
        let bytes = destination.as_bytes();
        let end = column.min(bytes.len());
        // the next byte can start a combining mark or another zero-width unit.
        if bytes.get(end).is_none_or(u8::is_ascii) && printable_ascii(&bytes[..end]) {
            self.cursor = start + end;
            return;
        }
        let mut remaining = column;
        self.cursor = start;
        for grapheme in destination.graphemes(true) {
            if matches!(grapheme, "\n" | "\r\n") {
                break;
            }
            let Some(next) = remaining.checked_sub(logical_width(grapheme)) else {
                break;
            };
            remaining = next;
            self.cursor += grapheme.len();
        }
    }
    fn word_left(&self) -> usize {
        let mut at = self.cursor;
        let mut seen_word = false;
        for (index, cluster) in self.text[..self.cursor].grapheme_indices(true).rev() {
            let space = cluster.chars().any(char::is_whitespace);
            if space && seen_word {
                break;
            }
            seen_word |= !space;
            at = index;
        }
        at
    }
    fn word_right(&self) -> usize {
        let mut seen_word = false;
        for (offset, cluster) in self.text[self.cursor..].grapheme_indices(true) {
            let space = cluster.chars().any(char::is_whitespace);
            if space && seen_word {
                return self.cursor + offset;
            }
            seen_word |= !space;
        }
        self.text.len()
    }
    fn erase(&mut self, start: usize, end: usize) {
        if start != end {
            self.recovery = None;
            self.shell_painted = false;
            self.preferred_column = None;
        }
        self.text.replace_range(start..end, "");
        self.cursor = self.at_or_after(start);
    }

    fn cut(&mut self, start: usize, end: usize) -> Option<String> {
        if start == end {
            return None;
        }
        let removed = self.text[start..end].to_owned();
        self.erase(start, end);
        Some(removed)
    }

    pub(super) fn edit_with_cut(&mut self, key: KeyEvent, last_cut: &mut String) {
        if key.modifiers == KeyModifiers::CONTROL && key.code == KeyCode::Char('y') {
            if !last_cut.is_empty() {
                self.insert_exact(last_cut);
            }
        } else if let Some(removed) = self.edit(key) {
            *last_cut = removed;
        }
    }

    fn edit(&mut self, key: KeyEvent) -> Option<String> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Char(ch @ ('p' | 'n')) if key.modifiers == KeyModifiers::CONTROL => {
                self.move_line(ch == 'p');
                return None;
            }
            KeyCode::Left if ctrl || alt => self.cursor = self.word_left(),
            KeyCode::Right if ctrl || alt => self.cursor = self.word_right(),
            KeyCode::Left | KeyCode::Char('b') if ctrl || key.code == KeyCode::Left => {
                self.cursor = self.previous();
            }
            KeyCode::Right | KeyCode::Char('f') if ctrl || key.code == KeyCode::Right => {
                self.cursor = self.next();
            }
            KeyCode::Char('b') if alt => self.cursor = self.word_left(),
            KeyCode::Char('f') if alt => self.cursor = self.word_right(),
            KeyCode::Home if ctrl => self.cursor = 0,
            KeyCode::End if ctrl => self.cursor = self.text.len(),
            KeyCode::Home | KeyCode::Char('a') if ctrl || key.code == KeyCode::Home => {
                self.cursor = self.line_start();
            }
            KeyCode::End | KeyCode::Char('e') if ctrl || key.code == KeyCode::End => {
                self.cursor = self.line_end();
            }
            KeyCode::Backspace if alt => return self.cut(self.word_left(), self.cursor),
            KeyCode::Backspace | KeyCode::Char('h') if ctrl || key.code == KeyCode::Backspace => {
                self.erase(self.backspace_start(), self.cursor);
            }
            KeyCode::Delete | KeyCode::Char('d') if ctrl || key.code == KeyCode::Delete => {
                self.erase(self.cursor, self.next());
            }
            KeyCode::Char('d') if alt => return self.cut(self.cursor, self.word_right()),
            KeyCode::Char('x') if key.modifiers == KeyModifiers::CONTROL => {
                return self.cut(0, self.text.len());
            }
            KeyCode::Char('w') if ctrl => return self.cut(self.word_left(), self.cursor),
            KeyCode::Char('u') if ctrl => {
                let start = self.line_start();
                return self.cut(
                    if start == self.cursor {
                        self.previous()
                    } else {
                        start
                    },
                    self.cursor,
                );
            }
            KeyCode::Char('k') if ctrl => {
                let end = self.line_end();
                return self.cut(
                    self.cursor,
                    if end == self.cursor { self.next() } else { end },
                );
            }
            KeyCode::Char('j') if ctrl => self.insert("\n"),
            KeyCode::Enter if alt || key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.insert("\n");
            }
            KeyCode::Char(character) if !ctrl && !alt => self.insert(&character.to_string()),
            _ => return None,
        }
        self.preferred_column = None;
        None
    }

    pub fn display(&self, width: usize) -> (String, usize) {
        let view = self.view(width);
        (view.text, view.after)
    }

    pub(super) fn position_hint(&self, width: usize) -> String {
        // Don't rescan a large paste on every edit or cursor move.
        let (mut hint, keys) = if self.len() > 16 << 10 {
            (format!("{} bytes", self.len()), "  ·  Ctrl-Home/End jump")
        } else {
            let line = self[..self.cursor].matches('\n').count() + 1;
            let total = line + self[self.cursor..].matches('\n').count();
            if total == 1 {
                return String::new();
            }
            (
                format!("line {line}/{total}"),
                "  ·  Ctrl-P/N move  ·  Ctrl-J newline",
            )
        };
        if hint.len() > width {
            return String::new();
        }
        if hint.len() + keys.width() <= width {
            hint.push_str(keys);
        }
        hint
    }

    fn view(&self, width: usize) -> DraftView {
        let budget = width.saturating_sub(1);
        // a wide pane can fit more than one window's grapheme count. Keep the
        // byte bound even when a longer combining sequence takes very few cells.
        let (range, cursor) = if budget > WINDOW_SIDE_SEQUENCES && self.len() <= WINDOW_SIDE_BYTES {
            (0..self.len(), self.cursor)
        } else {
            render_window(&self.text, self.cursor, budget)
        };
        let window = &self.text[range.clone()];
        let text = escape(window);
        let units = width_units(&text);
        let cursor = escape(&window[..cursor]).len();
        let split = units.partition_point(|unit| unit.end <= cursor);
        let before_limit = if split < units.len() {
            budget / 2
        } else {
            budget
        };
        let mut start = split;
        let mut before = 0;
        while start > 0 && before + units[start - 1].width <= before_limit {
            start -= 1;
            before += units[start].width;
        }
        let mut end = split;
        let mut after = 0;
        while end < units.len() && before + after + units[end].width <= budget {
            after += units[end].width;
            end += 1;
        }
        // near the end of a draft the suffix may need less than half the row.
        while start > 0 && before + after + units[start - 1].width <= budget {
            start -= 1;
            before += units[start].width;
        }
        let start = units.get(start).map_or(text.len(), |unit| unit.start);
        let end = units.get(end).map_or(text.len(), |unit| unit.start);
        DraftView {
            text: text[start..end].to_owned(),
            after,
            before_hidden: range.start != 0 || start != 0,
            after_hidden: range.end != self.len() || end != text.len(),
        }
    }
}

// Raw window bytes and grapheme count are bounded independently of draft size.
// Escaping expands each byte by at most eight; cell clipping happens afterwards.
const WINDOW_SIDE_BYTES: usize = 512;
const WINDOW_SIDE_SEQUENCES: usize = 128;

fn render_window(text: &str, cursor: usize, cells: usize) -> (std::ops::Range<usize>, usize) {
    let limit = cells.saturating_mul(16).clamp(32, WINDOW_SIDE_BYTES);
    let mut boundary = GraphemeCursor::new(cursor, text.len(), true);
    // full context preserves regional-indicator parity and joined sequences.
    let anchor = if boundary.is_boundary(text, 0).expect("complete draft") {
        cursor
    } else {
        boundary
            .prev_boundary(text, 0)
            .expect("complete draft")
            .unwrap_or(0)
    };
    let mut before = boundary.clone();
    let mut after = boundary;
    let (mut start, mut end) = (anchor, anchor);
    for _ in 0..WINDOW_SIDE_SEQUENCES {
        let Some(previous) = before.prev_boundary(text, 0).expect("complete draft") else {
            break;
        };
        if anchor - previous > limit {
            break;
        }
        start = previous;
    }
    for _ in 0..WINDOW_SIDE_SEQUENCES {
        let Some(next) = after.next_boundary(text, 0).expect("complete draft") else {
            break;
        };
        if next - anchor > limit {
            break;
        }
        end = next;
    }
    // omit oversized clusters, including the one containing an interior cursor.
    (start..end, anchor - start)
}

fn bounded_prefix(text: &str) -> &str {
    let mut end = 0;
    for (count, (at, grapheme)) in text.grapheme_indices(true).enumerate() {
        let next = at + grapheme.len();
        if next > WINDOW_SIDE_BYTES * 2 || count == WINDOW_SIDE_SEQUENCES * 2 {
            break;
        }
        end = next;
    }
    &text[..end]
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("    "),
            character if character.is_control() || super::layout_control(character) => {
                out.extend(character.escape_unicode());
            }
            character => out.push(character),
        }
    }
    out
}

fn logical_width(grapheme: &str) -> usize {
    match grapheme.chars().next().expect("nonempty grapheme") {
        '\t' => 4,
        ch if ch.is_control() || super::layout_control(ch) => ch.escape_unicode().len(),
        _ => grapheme.width(),
    }
}

// retain the hard-ended logical lines so resize accounting includes wide glyphs.
#[derive(Clone, Debug)]
pub(super) struct Footprint {
    columns: usize,
    breaks: usize,
    status: String,
    draft: String,
    cursor: usize,
}

impl Footprint {
    pub fn rows_around_cursor(self, columns: usize) -> (usize, usize) {
        let columns = columns.max(1);
        if columns == self.columns && !self.draft.contains('\n') {
            return (self.breaks, 0);
        }
        let (status_row, _) = reflow(&self.status, columns, usize::MAX);
        let (draft_row, cursor_row) = reflow(&self.draft, columns, self.cursor);
        (
            status_row + self.breaks + cursor_row,
            draft_row - cursor_row,
        )
    }
}

struct WidthUnit {
    start: usize,
    end: usize,
    width: usize,
}

fn printable_ascii(bytes: &[u8]) -> bool {
    bytes.iter().all(|byte| (b' '..=b'~').contains(byte))
}

// Unicode width can contract across grapheme boundaries (e.g. Tifinagh).
// Merge backwards until the units' independent widths equal the full prefix.
// No provisional width is exposed to clipping, wrapping, or cursor placement.
// Quadratic prefix measurements are restricted to bounded render windows.
fn width_units(text: &str) -> Vec<WidthUnit> {
    debug_assert!(text.len() <= WINDOW_SIDE_BYTES * 32);
    if printable_ascii(text.as_bytes()) {
        return (0..text.len())
            .map(|start| WidthUnit {
                start,
                end: start + 1,
                width: 1,
            })
            .collect();
    }
    generic_width_units(text)
}

fn generic_width_units(text: &str) -> Vec<WidthUnit> {
    let mut units: Vec<WidthUnit> = Vec::new();
    let mut total = 0;
    for (start, grapheme) in text.grapheme_indices(true) {
        let end = start + grapheme.len();
        let prefix_width = text[..end].width();
        let mut unit = WidthUnit {
            start,
            end,
            width: grapheme.width(),
        };
        while total + unit.width != prefix_width {
            let Some(previous) = units.pop() else { break };
            total -= previous.width;
            unit.start = previous.start;
            unit.width = text[unit.start..end].width();
        }
        total += unit.width;
        units.push(unit);
    }
    units
}

// wide sequences move as a unit when they do not fit the remaining cells.
fn reflow(text: &str, columns: usize, mut cursor: usize) -> (usize, usize) {
    let mut rows = 0;
    let mut caret_row = None;
    for (i, line) in text.split('\n').enumerate() {
        rows += usize::from(i > 0);
        let (wrapped, caret) = reflow_line(line, columns, cursor);
        let cells = line.width();
        if caret_row.is_none() && cursor <= cells {
            caret_row = Some(rows + caret);
        }
        cursor = cursor.saturating_sub(cells + 1);
        rows += wrapped;
    }
    (rows, caret_row.unwrap_or(rows))
}

fn reflow_line(text: &str, columns: usize, cursor: usize) -> (usize, usize) {
    let columns = columns.max(1);
    let (mut row, mut col, mut cells, mut cursor_row) = (0, 0, 0, 0);
    for unit in width_units(text) {
        let width = unit.width.min(columns);
        if col + width > columns {
            row += 1;
            col = 0;
        }
        if cells <= cursor {
            cursor_row = row;
        }
        col += width;
        // cursor offsets refer to logical cells, not the clamped row width.
        cells += unit.width;
    }
    (row, cursor_row)
}

pub(super) struct Layout {
    pub leading_gap: bool,
    pub status_gap: bool,
    pub status: String,
    pub prompt: String,
    pub draft: String,
    pub after: usize,
    pub caret: Option<(usize, usize)>,
}

pub(super) fn fit(text: &str, budget: usize) -> String {
    let text = bounded_prefix(text);
    let mut end = 0;
    let mut used = 0;
    for unit in width_units(text) {
        if used + unit.width > budget {
            break;
        }
        used += unit.width;
        end = unit.end;
    }
    text[..end].to_owned()
}

/// Fits a complete suffix in a bounded preview.
pub(super) fn fit_status_tail(text: &str, columns: usize, reserved: usize) -> &str {
    let budget = columns.saturating_sub(reserved);
    // keep the closing bracket inside the layout's bounded prefix after escaping controls.
    let sequences = (WINDOW_SIDE_SEQUENCES * 2).saturating_sub(reserved);
    let start = if text.len() > sequences {
        text.grapheme_indices(true)
            .rev()
            .take(sequences)
            .take_while(|(at, _)| text.len() - at <= WINDOW_SIDE_BYTES * 2)
            .last()
            .map_or(text.len(), |(at, _)| at)
    } else {
        0
    };
    let text = &text[start..];
    if text.width() <= budget {
        return text;
    }
    let mut start = text.len();
    let mut remaining = budget;
    for unit in width_units(text).into_iter().rev() {
        if unit.width > remaining {
            break;
        }
        remaining -= unit.width;
        start = unit.start;
    }
    &text[start..]
}

impl Layout {
    pub fn new(draft: &Draft, prompt: &str, status: &str, columns: usize, rows: u16) -> Self {
        use unicode_width::UnicodeWidthStr as _;
        // leave the last column untouched, including for the margin and prompt.
        let budget = columns.saturating_sub(1);
        let idle_message = prompt == "> " && rows > 1 && status.is_empty();
        let short = if prompt.starts_with("approve") {
            "y/N> "
        } else if prompt.starts_with("retry yes") {
            "retry y> "
        } else if prompt.starts_with("retry no") {
            "retry n> "
        } else if prompt == "deciding> " {
            "wait> "
        } else if prompt.starts_with("answer") || prompt == "find> " {
            "?> "
        } else {
            "> "
        };
        // the draft is what is being edited, so it keeps at least half the line.
        let prompt = fit(
            if prompt.len() <= WINDOW_SIDE_BYTES && prompt.width() * 2 <= budget {
                prompt
            } else {
                short
            },
            budget,
        );
        let multiline = !matches!(short, "y/N> " | "retry y> " | "retry n> " | "wait> ")
            && !matches!(prompt.as_str(), "find> " | "file> ");
        let position = idle_message.then(|| draft.position_hint(columns.saturating_sub(3)));
        let mut layout = Self::with_label(
            draft,
            prompt,
            position.as_deref().unwrap_or(status),
            columns,
            rows,
            true,
        );
        if rows > 1 && multiline {
            layout.multiline(draft, columns, rows);
        }
        layout
    }

    pub(super) fn with_label(
        draft: &Draft,
        mut prompt: String,
        status: &str,
        columns: usize,
        rows: u16,
        mark_hidden: bool,
    ) -> Self {
        use unicode_width::UnicodeWidthStr as _;
        let budget = columns.saturating_sub(1);
        let view = draft.view(columns.saturating_sub(prompt.width()));
        let status = if rows > 1 {
            let status = super::display_text(bounded_prefix(status)).replace(['\n', '\t'], " ");
            fit(&format!("  {status}"), budget).trim_end().to_owned()
        } else {
            String::new()
        };
        if mark_hidden && prompt.ends_with("> ") {
            // Keep the hint on the cursor row when a short pane shrinks into scrollback.
            let marker = match (view.before_hidden, view.after_hidden) {
                (true, true) => "↔ ",
                (true, false) => "« ",
                (false, true) => "» ",
                (false, false) => "> ",
            };
            prompt.replace_range(prompt.len() - 2.., marker);
        }
        Self {
            leading_gap: rows > 1 + u16::from(!status.is_empty()),
            status_gap: rows >= 4 && !status.is_empty(),
            status,
            prompt,
            draft: view.text,
            after: view.after,
            caret: None,
        }
    }

    fn multiline(&mut self, draft: &Draft, columns: usize, rows: u16) {
        let (range, cursor) = render_window(&draft.text, draft.cursor, columns.saturating_mul(6));
        let window = &draft.text[range.clone()];
        let before = &window[..cursor];
        let line = before.matches('\n').count();
        let col = before.rsplit('\n').next().map_or(0, str::len);
        let lines: Vec<_> = window.split('\n').collect();
        if lines.len() == 1 {
            return;
        }
        let reserved = usize::from(!self.status.is_empty());
        let visible = (usize::from(rows) - reserved).clamp(1, 6).min(lines.len());
        let start = line.saturating_sub(visible / 2).min(lines.len() - visible);
        let end = start + visible;
        // Decoration yields to the draft, rather than scrolling it through the feed.
        let spare = usize::from(rows) - reserved - visible;
        self.leading_gap &= spare > 0;
        self.status_gap &= spare > 1;
        let mut above = range.start > 0 || start > 0;
        let mut below = range.end < draft.len() || end < lines.len();
        let gutter = self.prompt.width();
        self.draft.clear();
        for (n, text) in lines.iter().enumerate().take(end).skip(start) {
            if n > start {
                self.draft.push('\n');
                self.draft.push_str(&" ".repeat(gutter));
            }
            let view = Draft::excerpt(text, if n == line { col } else { 0 })
                .view(columns.saturating_sub(gutter));
            if n == line {
                self.caret = Some((line - start, gutter + view.text.width() - view.after));
                above |= view.before_hidden;
                below |= view.after_hidden;
            }
            self.draft.push_str(&view.text);
        }
        self.after = 0;
        if self.prompt.ends_with(' ') {
            let marker = match (above, below) {
                (true, true) => "↔ ",
                (true, false) => "« ",
                (false, true) => "» ",
                (false, false) => "> ",
            };
            if let Some((at, ending)) = self.prompt.char_indices().rev().nth(1)
                && matches!(ending, '>' | '«' | '»' | '↔')
            {
                self.prompt.replace_range(at.., marker);
            }
        }
    }

    pub fn footprint(&self, columns: usize) -> Footprint {
        let draft = format!("{}{}", self.prompt, self.draft);
        let cursor = self.caret.map_or_else(
            || draft.width().saturating_sub(self.after),
            |(row, col)| {
                draft
                    .split('\n')
                    .take(row)
                    .map(|line| line.width() + 1)
                    .sum::<usize>()
                    + col
            },
        );
        Footprint {
            columns,
            breaks: usize::from(self.leading_gap)
                + usize::from(self.status_gap)
                + usize::from(!self.status.is_empty()),
            status: self.status.clone(),
            draft,
            cursor,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_units_match_generic_measurement() {
        let fields = |units: Vec<WidthUnit>| {
            units
                .into_iter()
                .map(|unit| (unit.start, unit.end, unit.width))
                .collect::<Vec<_>>()
        };
        let printable: String = (b' '..=b'~').map(char::from).collect();
        for text in [
            String::new(),
            " ".to_owned(),
            "~".to_owned(),
            "hello, world!".to_owned(),
            printable.clone(),
            printable.repeat(10),
            "x".repeat(WINDOW_SIDE_BYTES * 2),
            escape("before\tafter\nnext"),
            escape("before\t界👩‍💻e\u{301}"),
            "abc界xyz".to_owned(),
            "abc👩‍💻🇺🇸xyz".to_owned(),
            "ae\u{301}z".to_owned(),
            "a\u{2d4f}\u{2d7f}\u{2d3e}z".to_owned(),
            "a\n\t\0\x1b\x7fz".to_owned(),
        ] {
            assert_eq!(
                fields(width_units(&text)),
                fields(generic_width_units(&text)),
                "{text:?}"
            );
        }
    }

    #[test]
    fn escape_preserves_control_literals_and_unicode() {
        for (text, expected) in [
            ("", ""),
            ("plain ASCII ~", "plain ASCII ~"),
            ("\n", "\\n"),
            ("\t", "    "),
            ("\0", "\\u{0}"),
            ("\x7f", "\\u{7f}"),
            ("\x1b", "\\u{1b}"),
            ("\u{202e}abc\u{2069}", r"\u{202e}abc\u{2069}"),
            ("界", "界"),
            ("👩‍💻", "👩‍💻"),
            ("a\n\t\0\x7f\x1b界👩‍💻", "a\\n    \\u{0}\\u{7f}\\u{1b}界👩‍💻"),
        ] {
            assert_eq!(escape(text), expected, "{text:?}");
        }
    }

    #[test]
    fn ctrl_h_erases_alt_d_deletes_a_word_and_other_alt_letters_insert_nothing() {
        let ctrl = |letter| KeyEvent::new(KeyCode::Char(letter), KeyModifiers::CONTROL);
        let alt = |letter| KeyEvent::new(KeyCode::Char(letter), KeyModifiers::ALT);
        let mut draft = Draft::default();
        draft.set("one two");
        draft.edit(ctrl('h'));
        assert_eq!(&*draft, "one tw");
        draft.edit(alt('x'));
        assert_eq!(&*draft, "one tw");
        draft.edit(alt('b'));
        draft.edit(alt('d'));
        assert_eq!(&*draft, "one ");
        draft.edit(KeyCode::Char('é').into());
        assert_eq!(&*draft, "one é");
    }

    #[test]
    fn activity_has_blank_lines_above_and_below_but_idle_stays_compact() {
        let draft = Draft::default();
        let active = Layout::new(&draft, "> ", "[thinking]", 80, 24);
        assert_eq!(active.footprint(80).rows_around_cursor(80).0, 3);
        assert_eq!(active.footprint(80).rows_around_cursor(100).0, 3);
        let idle = Layout::new(&draft, "> ", "", 80, 24);
        assert_eq!(idle.footprint(80).rows_around_cursor(80).0, 1);
    }

    #[test]
    fn contracted_sequences_are_indivisible_for_resize_clipping_and_cursor() {
        let ligature = "\u{2d4f}\u{2d7f}\u{2d3e}";
        assert_eq!(ligature.graphemes(true).next().unwrap().width(), 2);
        assert_eq!(ligature.width(), 1);
        assert_eq!(fit(&format!("{ligature}x"), 1), ligature);
        let mut draft = Draft::default();
        draft.set(ligature);
        for cursor in [0, 3, 6, 9] {
            draft.cursor = cursor;
            let layout = Layout::new(&draft, "> ", "", 80, 24);
            assert_eq!(layout.draft, ligature);
            assert_eq!(layout.after, usize::from(cursor < 9));
            assert_eq!(layout.footprint(80).cursor, if cursor < 9 { 2 } else { 3 });
            assert_eq!(layout.footprint(80).rows_around_cursor(3).0, 1);
            assert_eq!(
                draft.display(2),
                (ligature.to_owned(), usize::from(cursor < 9))
            );
        }
        // The provisional two-cell prefix must not wrap before contracting.
        let text = format!("ab{ligature}界x");
        for (cursor, expected) in [(0, 0), (2, 0), (3, 1), (5, 1), (6, 1)] {
            assert_eq!(reflow(&text, 3, cursor), (1, expected));
        }
        assert_eq!(reflow(&format!("abc{ligature}界"), 3, 3), (1, 1));
        assert_eq!(reflow(&format!("界{ligature}x"), 1, 2), (2, 1));
    }

    #[test]
    fn sequence_layout_keeps_home_middle_end_and_reflow_in_bounds() {
        for text in [
            "👩‍💻👩‍💻👩‍💻",
            "✈️✈️✈️",
            "🇺🇸🇨🇦🇯🇵",
            "e\u{301}界e\u{301}界",
            "\u{301}\u{200d}",
            "لا",
            "ل\u{061c}ا",
            "\u{2d4f}\u{2d7f}\u{2d3e}",
            "\x1b[31m\n\t界",
        ] {
            let mut draft = Draft::default();
            draft.insert(text);
            draft.edit(key(KeyCode::Home, KeyModifiers::CONTROL));
            assert_eq!(draft.cursor, 0);
            loop {
                for columns in [0, 1, 2, 3, 4, 5, 8, 10, 80] {
                    let layout = Layout::new(&draft, "> ", text, columns, 24);
                    assert!(
                        layout
                            .draft
                            .split('\n')
                            .enumerate()
                            .all(|(n, line)| line.width()
                                + usize::from(n == 0) * layout.prompt.width()
                                <= columns.saturating_sub(1)),
                        "{text:?} at {} in {columns}",
                        draft.cursor
                    );
                    assert!(layout.after <= layout.draft.width());
                    assert!(!layout.draft.contains('\x1b'));
                    let footprint = layout.footprint(columns);
                    assert!(
                        footprint.cursor
                            <= footprint
                                .draft
                                .split('\n')
                                .map(|line| line.width() + 1)
                                .sum::<usize>()
                    );
                    for resized in [0, 1, 2, 3, 5, 80] {
                        footprint.clone().rows_around_cursor(resized);
                    }
                }
                assert_eq!(&*draft, text);
                if draft.cursor == text.len() {
                    break;
                }
                draft.edit(key(KeyCode::Right, KeyModifiers::NONE));
            }
        }
    }

    #[test]
    fn joined_sequences_have_sequence_aware_cursor_offsets() {
        let mut draft = Draft::default();
        draft.set("👩‍💻👩‍💻👩‍💻");
        for (cursor, after) in [
            (0, 6),
            ("👩".len(), 6),
            ("👩‍💻".len(), 4),
            (draft.text.len(), 0),
        ] {
            draft.cursor = cursor;
            let layout = Layout::new(&draft, "> ", "", 80, 24);
            assert_eq!(layout.draft, "👩‍💻👩‍💻👩‍💻");
            assert_eq!(layout.after, after);
            assert_eq!(layout.footprint(80).cursor, 8 - after);
        }
        assert_eq!(reflow("👩‍💻👩‍💻👩‍💻", 3, 4), (2, 2));
        assert_eq!(reflow("✈️✈️✈️", 3, 2), (2, 1));
        assert_eq!(reflow("🇺🇸🇨🇦🇯🇵", 3, 6), (2, 2));
        assert_eq!(fit("👩‍💻x", 2), "👩‍💻");
        assert_eq!(fit("✈️x", 1), "");
    }

    #[test]
    fn composer_lines_fit_even_at_degenerate_widths() {
        use unicode_width::UnicodeWidthStr as _;
        let mut draft = Draft::default();
        draft.set("hello 界 world\nnext");
        for columns in [0, 1, 2, 10, 14, 80] {
            for prompt in ["> ", "answer [blank skips]> ", "approve [y/N]> "] {
                let layout = Layout::new(&draft, prompt, "long status 界", columns, 24);
                assert!(layout.status.width() <= columns.saturating_sub(1));
                assert!(
                    layout
                        .draft
                        .split('\n')
                        .enumerate()
                        .all(|(n, line)| line.width()
                            + usize::from(n == 0) * layout.prompt.width()
                            <= columns.saturating_sub(1))
                );
                assert!(layout.after <= layout.draft.width());
            }
        }
    }

    #[test]
    fn a_long_prompt_shortens_before_it_crowds_the_draft() {
        let mut draft = Draft::default();
        draft.set(&"x".repeat(100));
        for (prompt, short) in [
            ("answer [blank skips]> ", "?« "),
            ("approve [y/N]> ", "y/N« "),
        ] {
            let narrow = Layout::new(&draft, prompt, "", 24, 24);
            assert_eq!(narrow.prompt, short);
            assert!(narrow.draft.width() >= 15, "{:?}", narrow.draft);
            assert_eq!(
                Layout::new(&draft, prompt, "", 80, 24).prompt,
                prompt.replace('>', "«")
            );
        }
    }

    #[test]
    fn short_panes_keep_the_draft_and_fit_the_status_before_adding_blank_lines() {
        let mut draft = Draft::default();
        draft.set("fix");
        for rows in 1..=5 {
            let layout = Layout::new(&draft, "> ", "[working]", 80, rows);
            assert_eq!(layout.draft, "fix");
            assert_eq!(layout.status.is_empty(), rows == 1);
            assert_eq!(layout.leading_gap, rows >= 3);
            assert_eq!(layout.status_gap, rows >= 4);
            assert_eq!(
                layout.footprint(80).rows_around_cursor(80),
                (usize::from(rows.min(4) - 1), 0)
            );
            let idle = Layout::new(&draft, "> ", "", 80, rows);
            assert_eq!(
                idle.footprint(80).rows_around_cursor(80),
                (usize::from(rows > 1), 0)
            );
        }
    }

    #[test]
    fn clipped_drafts_show_their_hidden_sides_even_with_a_hint_or_a_single_row() {
        let mut draft = Draft::default();
        draft.set(&"0123456789".repeat(12));
        for (cursor, label) in [(0, "» "), (60, "↔ "), (120, "« ")] {
            draft.cursor = cursor;
            let layout = Layout::new(&draft, "> ", "", 40, 2);
            assert_eq!(layout.prompt, label);
            assert_eq!(layout.prompt.width(), 2);
            assert_eq!(layout.status, "");
            assert_eq!(layout.footprint(40).rows_around_cursor(40), (1, 0));
            assert_eq!((layout.draft, layout.after), draft.display(38));
            for hint in ["[thinking]", "Right completes $fixture-note"] {
                let active = Layout::new(&draft, "> ", hint, 40, 2);
                assert_eq!(active.prompt, label);
                assert_eq!(active.status.trim(), hint);
            }
            for prompt in [
                "answer [blank skips]> ",
                "find> ",
                "loading> ",
                "retry yes [Enter]> ",
            ] {
                let row = Layout::new(&draft, prompt, "", 64, 2);
                assert_eq!(row.prompt, prompt.replace("> ", label));
            }
            assert_eq!(Layout::new(&draft, "> ", "", 40, 1).prompt, label);
            assert_eq!(Layout::new(&draft, "> ", "", 160, 2).prompt, "> ");
        }
    }

    #[test]
    fn multiline_keeps_a_blank_line_and_erases_both_sides_of_the_caret() {
        let mut draft = Draft::default();
        draft.set("first\n\n界last");
        draft.edit(key(KeyCode::Char('p'), KeyModifiers::CONTROL));
        let layout = Layout::new(&draft, "> ", "[thinking]", 40, 5);
        assert_eq!(layout.draft, "first\n  \n  界last");
        assert_eq!(layout.caret, Some((1, 2)));
        assert_eq!(layout.footprint(40).rows_around_cursor(40), (3, 1));
        assert_eq!(layout.footprint(40).rows_around_cursor(7).1, 2);
    }

    #[test]
    fn idle_multiline_drafts_show_the_current_line_without_losing_the_clip_marker() {
        let mut draft = Draft::default();
        draft.insert("first\r\nthis is a longer middle line\r\n");
        let layout = |draft: &Draft, width| Layout::new(draft, "> ", "", width, 8);
        assert_eq!(
            layout(&draft, 80).status,
            "  line 3/3  ·  Ctrl-P/N move  ·  Ctrl-J newline"
        );
        draft.edit(key(KeyCode::Char('p'), KeyModifiers::CONTROL));
        let narrow = layout(&draft, 20);
        assert_eq!(narrow.status, "  line 2/3");
        assert_eq!(narrow.prompt, "» ");
        assert_eq!(layout(&draft, 10).status, "");
        assert_eq!(
            Layout::new(&draft, "> ", "[working]", 80, 8).status,
            "  [working]"
        );
        assert_eq!(
            Layout::new(&draft, "answer [blank skips]> ", "", 80, 8).status,
            ""
        );
        assert_eq!(Layout::new(&draft, "> ", "", 80, 1).status, "");
        draft.set(r"literal\ntext");
        assert_eq!(layout(&draft, 80).status, "");
        draft.set(&"界".repeat(30_000));
        assert!(layout(&draft, 80).status.contains("90000 bytes"));
    }

    #[test]
    fn footprint_tracks_reflowed_status_and_cursor_in_middle_of_draft() {
        let footprint = Footprint {
            columns: 80,
            breaks: 3,
            status: "s".repeat(70),
            draft: "d".repeat(60),
            cursor: 35,
        };
        assert_eq!(footprint.clone().rows_around_cursor(80).0, 3);
        assert_eq!(footprint.clone().rows_around_cursor(10), (12, 2));
        assert_eq!(footprint.rows_around_cursor(100).0, 3);
        let empty = Footprint {
            columns: 80,
            breaks: 1,
            status: String::new(),
            draft: String::new(),
            cursor: 0,
        };
        assert_eq!(empty.rows_around_cursor(1).0, 1);
        let boundary = Footprint {
            columns: 80,
            breaks: 3,
            status: "s".repeat(20),
            draft: "d".repeat(20),
            cursor: 20,
        };
        assert_eq!(boundary.rows_around_cursor(10).0, 5);
        // six wide glyphs take three five-column rows, not ceil(12 / 5).
        let wide = Footprint {
            columns: 80,
            breaks: 3,
            status: "界".repeat(6),
            draft: "draft".into(),
            cursor: 5,
        };
        assert_eq!(wide.rows_around_cursor(5).0, 5);
    }

    #[test]
    fn huge_inputs_have_bounded_measurement_windows() {
        for text in [
            "x".repeat(100_000),
            "ل\u{061c}ا".repeat(20_000),
            format!("ل{}ا", "\u{061c}".repeat(50_000)),
            format!("a{}z", "\u{301}".repeat(100_000)),
        ] {
            let mut draft = Draft::default();
            draft.set(&text);
            for cursor in [0, text.char_indices().nth(20).unwrap().0, text.len()] {
                draft.cursor = cursor;
                let (range, local) = render_window(&text, cursor, 80);
                let window = &text[range];
                assert!(window.len() <= 2 * WINDOW_SIDE_BYTES);
                assert!(window.graphemes(true).count() <= 2 * WINDOW_SIDE_SEQUENCES);
                assert!(local <= window.len());
                let layout = Layout::new(&draft, "> ", &text, 80, 24);
                assert!(layout.draft.width() + layout.prompt.width() < 80);
                assert!(layout.status.width() < 80);
                assert!(layout.after <= layout.draft.width());
                assert_eq!(draft.text, text);
                assert_eq!(draft.cursor, cursor);
            }
        }
        let text = "x".repeat(100_000);
        let mut draft = Draft::default();
        draft.set(&text);
        assert_eq!(draft.display(80), ("x".repeat(79), 0));
        draft.edit(key(KeyCode::Home, KeyModifiers::NONE));
        assert_eq!(draft.display(80), ("x".repeat(79), 79));
        let arabic = "ل\u{061c}ا";
        assert_eq!(arabic.width(), 1);
        assert_eq!(fit(&format!("{arabic}x"), 1), arabic);
    }

    // check rendering at every scalar offset, including the interior of a cluster.
    #[test]
    fn cursor_local_windows_match_forward_segmentation() {
        fn check(text: &str, cursor: usize, cells: usize) {
            assert_eq!(
                render_window(text, cursor, cells),
                forward_window(text, cursor, cells),
                "cursor={cursor} cells={cells} text={text:?}"
            );
        }
        let pieces = [
            "a",
            "界",
            "e\u{301}",
            "👩‍💻",
            "🇦🇧🇨",
            "क्‍क",
            "\r\n",
            "\t",
            "ل\u{061c}ا",
        ];
        let mut random = 31_u64;
        let mut next = |bound: u64| {
            random = random
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            usize::try_from(random % bound).unwrap()
        };
        for _ in 0..24 {
            let text: String = (0..next(32))
                .map(|_| pieces[next(pieces.len() as u64)])
                .collect();
            for cursor in text
                .char_indices()
                .map(|(at, _)| at)
                .chain(std::iter::once(text.len()))
            {
                for cells in [0, 2, 80] {
                    check(&text, cursor, cells);
                }
            }
        }
        // the limits themselves: sequence count, byte size, and flag parity.
        for text in [
            "x".repeat(128),
            "x".repeat(129),
            "界".repeat(171),
            format!("prefix a{}distinct suffix", "\u{301}".repeat(600)),
            format!("🇦{}tail", "🇧".repeat(201)),
            format!("🇦{}tail", "🇧".repeat(202)),
        ] {
            let offsets: Vec<_> = text
                .char_indices()
                .map(|(at, _)| at)
                .chain(std::iter::once(text.len()))
                .collect();
            for index in [0, 1, 2, offsets.len() / 2, offsets.len() - 1] {
                for cells in [2, 80] {
                    check(&text, offsets[index], cells);
                }
            }
        }
    }

    // the original forward traversal is an independent differential oracle.
    fn forward_window(text: &str, cursor: usize, cells: usize) -> (std::ops::Range<usize>, usize) {
        let limit = cells.saturating_mul(16).clamp(32, WINDOW_SIDE_BYTES);
        let mut before = std::collections::VecDeque::new();
        let mut start = cursor;
        let mut end = cursor;
        let mut anchor = cursor;
        let mut after_count = 0;
        for (at, grapheme) in text.grapheme_indices(true) {
            let next = at + grapheme.len();
            if next <= cursor {
                before.push_back((at, next));
                while before.len() > WINDOW_SIDE_SEQUENCES
                    || before
                        .front()
                        .is_some_and(|&(first, _)| next - first > limit)
                {
                    before.pop_front();
                }
                start = before.front().map_or(next, |&(first, _)| first);
                end = next;
            } else {
                // an interior scalar cursor is displayed at the grapheme's start.
                if at <= cursor {
                    anchor = at;
                    end = at;
                    if before.is_empty() {
                        start = at;
                    }
                }
                if next - anchor > limit || after_count == WINDOW_SIDE_SEQUENCES {
                    break;
                }
                after_count += 1;
                end = next;
            }
        }
        // a single oversized grapheme is omitted rather than split or escaped.
        (start..end, anchor - start)
    }

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }
    #[test]
    fn cursor_and_delete_step_over_a_visible_character() {
        for cluster in ["👩‍💻", "🇨🇭", "e\u{301}"] {
            let mut draft = Draft::default();
            draft.set(&format!("a{cluster}b"));
            draft.edit(key(KeyCode::Left, KeyModifiers::NONE));
            draft.edit(key(KeyCode::Char('b'), KeyModifiers::CONTROL));
            draft.insert("X");
            assert_eq!(draft.text, format!("aX{cluster}b"));
            draft.edit(key(KeyCode::Right, KeyModifiers::NONE));
            draft.edit(key(KeyCode::Backspace, KeyModifiers::NONE));
            assert_eq!(draft.text, "aXb");
            draft.set(&format!("{cluster}z"));
            draft.edit(key(KeyCode::Home, KeyModifiers::NONE));
            draft.edit(key(KeyCode::Delete, KeyModifiers::NONE));
            assert_eq!(draft.text, "z");
        }
    }

    #[test]
    fn adjacent_clusters_can_join_across_an_edit() {
        let mut draft = Draft::default();
        for (initial, steps, insertion, expected) in [
            ("\u{301}z", 0, "e", "e\u{301}Xz"),
            ("👩💻z", 1, "\u{200d}", "👩‍💻Xz"),
        ] {
            draft.set(initial);
            draft.edit(KeyCode::Home.into());
            for _ in 0..steps {
                draft.edit(KeyCode::Right.into());
            }
            draft.insert(insertion);
            draft.insert("X");
            assert_eq!(draft.text, expected);
        }

        draft.set("🇨x🇭🇫🇷");
        draft.edit(KeyCode::Home.into());
        draft.edit(KeyCode::Right.into());
        draft.edit(KeyCode::Delete.into());
        draft.insert("X");
        assert_eq!(draft.text, "🇨🇭X🇫🇷");
    }

    #[test]
    fn motion_and_delete_follow_a_newly_inserted_joiner() {
        let mut draft = Draft::default();
        draft.set("a👩💻z");
        draft.edit(KeyCode::Home.into());
        draft.edit(KeyCode::Right.into());
        draft.edit(KeyCode::Right.into());
        draft.insert("\u{200d}");
        assert_eq!(&draft[..draft.cursor], "a👩‍💻");
        draft.edit(KeyCode::Left.into());
        assert_eq!(&draft[..draft.cursor], "a");
        draft.edit(KeyCode::Right.into());
        assert_eq!(&draft[..draft.cursor], "a👩‍💻");
        draft.edit(KeyCode::Left.into());
        draft.edit(KeyCode::Delete.into());
        assert_eq!((&*draft, draft.cursor), ("az", 1));
    }

    #[test]
    fn narrow_view_keeps_flag_parity_on_both_sides_of_the_cursor() {
        for last in ["", "🇨"] {
            let text = format!("x{}{last}y", "🇨🇭".repeat(135));
            let mut draft = Draft::default();
            draft.set(&text);
            for (at, _) in text.grapheme_indices(true).rev() {
                draft.edit(KeyCode::Left.into());
                assert_eq!(draft.cursor, at);
                let (visible, _) = draft.display(9);
                assert!(text.contains(&visible));
                let mut seen = visible.graphemes(true).peekable();
                while let Some(cluster) = seen.next() {
                    if cluster == "🇨" {
                        assert_eq!(last, cluster);
                        assert!(matches!(seen.peek(), Some(&"y") | None));
                    } else {
                        assert!(matches!(cluster, "🇨🇭" | "x" | "y"));
                    }
                }
            }
            for (at, cluster) in text.grapheme_indices(true) {
                draft.edit(KeyCode::Right.into());
                assert_eq!(draft.cursor, at + cluster.len());
            }
        }
    }

    #[test]
    fn backspace_corrects_one_thai_mark_at_a_time() {
        let mut draft = Draft::default();
        draft.set("กิ้");
        draft.edit(KeyCode::Backspace.into());
        assert_eq!(draft.text, "กิ");
        draft.edit(key(KeyCode::Char('h'), KeyModifiers::CONTROL));
        assert_eq!(draft.text, "ก");
        draft.set("ซ้ำ");
        draft.edit(KeyCode::Backspace.into());
        assert_eq!(draft.text, "ซ้");
        draft.edit(KeyCode::Home.into());
        draft.edit(KeyCode::Delete.into());
        assert!(draft.is_empty());
    }

    #[test]
    fn word_and_line_keys_keep_the_cursor_between_clusters() {
        let mut draft = Draft::default();
        draft.set("one \u{301}two\r\nnext");
        draft.edit(key(KeyCode::Home, KeyModifiers::CONTROL));
        draft.edit(key(KeyCode::Right, KeyModifiers::CONTROL));
        assert_eq!(&draft[..draft.cursor], "one");
        draft.edit(key(KeyCode::Right, KeyModifiers::CONTROL));
        assert_eq!(&draft[..draft.cursor], "one \u{301}two");
        draft.edit(key(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert_eq!(draft.text, "one \u{301}\r\nnext");
        draft.edit(key(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert_eq!(draft.text, "\r\nnext");
        draft.edit(KeyCode::End.into());
        assert_eq!(draft.cursor, 0);
        draft.edit(key(KeyCode::Char('k'), KeyModifiers::CONTROL));
        assert_eq!(draft.text, "next");
    }

    #[test]
    fn middle_editing_and_unicode_boundaries_preserve_the_unsent_text() {
        let mut draft = Draft::default();
        draft.set("aéz");
        draft.edit(key(KeyCode::Left, KeyModifiers::NONE));
        draft.edit(key(KeyCode::Backspace, KeyModifiers::NONE));
        draft.edit(key(KeyCode::Char('界'), KeyModifiers::NONE));
        assert_eq!(&*draft, "a界z");
        draft.edit(key(KeyCode::Delete, KeyModifiers::NONE));
        assert_eq!(&*draft, "a界");
        assert!(draft.text.is_char_boundary(draft.cursor));
    }
    #[test]
    fn word_and_line_keys_apply_at_the_cursor() {
        let mut draft = Draft::default();
        draft.set("one two three");
        draft.edit(key(KeyCode::Left, KeyModifiers::CONTROL));
        draft.edit(key(KeyCode::Char('w'), KeyModifiers::CONTROL));
        assert_eq!(&*draft, "one three");
        draft.edit(key(KeyCode::Char('k'), KeyModifiers::CONTROL));
        assert_eq!(&*draft, "one ");
        draft.edit(key(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(&*draft, "");
    }
    #[test]
    fn vertical_motion_keeps_the_column_through_a_short_line() {
        let mut draft = Draft::default();
        draft.set("first\nx\nlast");
        for (ch, before) in [
            ('p', "first\nx"),
            ('p', "firs"),
            ('n', "first\nx"),
            ('n', "first\nx\nlast"),
        ] {
            draft.edit(key(KeyCode::Char(ch), KeyModifiers::CONTROL));
            assert_eq!(&draft[..draft.cursor], before);
        }
    }

    #[test]
    fn vertical_motion_counts_escaped_cells_and_stops_between_graphemes() {
        for (source, target, before) in [
            ("abc", "\tX", ""),
            ("\t", "e\u{301}界!z", "e\u{301}界!"),
            ("ab", "a橋z", "a"),
            ("a", "e\u{301}z", "e\u{301}"),
            ("a", "a\u{200b}z", "a\u{200b}"),
            ("12345", "\x07Z", "\x07"),
            ("1234567", "\u{202e}z", ""),
            ("\u{061c}", "12345678", "1234567"),
            ("\rZ", "1234567", "123456"),
            ("a", "👩‍🔧z", ""),
            ("ab", "👩‍🔧z", "👩‍🔧"),
            ("", "\u{200b}x", "\u{200b}"),
            ("abcdef", "", ""),
        ] {
            let mut draft = Draft::default();
            draft.set(&format!("{source}\r\n{target}\r\nend"));
            draft.edit(key(KeyCode::Home, KeyModifiers::CONTROL));
            draft.edit(KeyCode::End.into());
            let down = key(KeyCode::Char('n'), KeyModifiers::CONTROL);
            draft.edit(down);
            assert_eq!(&draft[source.len() + 2..draft.cursor], before);
        }
    }

    #[test]
    fn vertical_motion_at_the_edges_keeps_the_column_until_an_edit_or_horizontal_move() {
        let mut draft = Draft::default();
        let ctrl = |ch| key(KeyCode::Char(ch), KeyModifiers::CONTROL);
        let mut cut = String::from("ab");
        for (change, expected) in [
            (None, "last"),
            (Some(KeyCode::End.into()), ""),
            (Some(ctrl('y')), "la"),
        ] {
            draft.set("last\n");
            draft.edit(key(KeyCode::Home, KeyModifiers::CONTROL));
            draft.edit(KeyCode::End.into());
            draft.edit(ctrl('n'));
            draft.edit(ctrl('n')); // the trailing empty line has no next line.
            if let Some(key) = change {
                draft.edit_with_cut(key, &mut cut);
            }
            draft.edit(ctrl('p'));
            assert_eq!(&draft[..draft.cursor], expected);
            draft.edit(ctrl('p')); // the first line has no previous line.
            assert_eq!(&draft[..draft.cursor], expected);
        }
        draft.set("first\nx\nlast");
        draft.edit(ctrl('p'));
        draft.insert("Z");
        draft.edit(ctrl('p'));
        assert_eq!(&draft[..draft.cursor], "fi");
    }

    #[test]
    fn line_keys_edit_one_pasted_line_at_a_time() {
        let mut draft = Draft::default();
        draft.insert("first\r\n界é\r\nlast");
        draft.edit(key(KeyCode::Home, KeyModifiers::CONTROL));
        draft.edit(key(KeyCode::Char('e'), KeyModifiers::CONTROL));
        assert_eq!(&draft[..draft.cursor], "first");
        draft.edit(key(KeyCode::End, KeyModifiers::CONTROL));
        assert_eq!(draft.cursor, draft.len());
        draft.edit(key(KeyCode::Char('a'), KeyModifiers::CONTROL));
        assert_eq!(&draft[..draft.cursor], "first\n界é\n");
        draft.edit(key(KeyCode::Left, KeyModifiers::NONE));
        draft.edit(key(KeyCode::Home, KeyModifiers::NONE));
        assert_eq!(&draft[..draft.cursor], "first\n");
        draft.edit(key(KeyCode::End, KeyModifiers::NONE));
        assert_eq!(&draft[..draft.cursor], "first\n界é");
        draft.edit(key(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(&*draft, "first\n\nlast");
        draft.edit(key(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(&*draft, "first\nlast");
        draft.edit(key(KeyCode::Char('k'), KeyModifiers::CONTROL));
        assert_eq!(&*draft, "firstlast");
        draft.insert("\n");
        draft.edit(key(KeyCode::Char('k'), KeyModifiers::CONTROL));
        assert_eq!(&*draft, "first\n");
    }

    #[test]
    fn a_draft_that_fits_stays_whole_as_the_caret_moves() {
        let mut draft = Draft::default();
        for text in [
            "0123456789abcdef",
            "abc橋de橋漢字",
            "abcd\nmore",
            "a👩‍🔧e\u{301}abc",
        ] {
            draft.set(text);
            let visible = escape(text);
            let width = visible.width() + 1;
            for _ in 0..=text.graphemes(true).count() {
                let (rendered, after) = draft.display(width);
                assert_eq!(rendered, visible, "cursor {} in {text:?}", draft.cursor);
                assert_eq!(after, escape(&text[draft.cursor..]).width());
                draft.edit(key(KeyCode::Left, KeyModifiers::NONE));
            }
        }
    }

    #[test]
    fn a_wide_pane_shows_a_fitting_plain_draft_through_both_edges() {
        for text in ["abcdefghij".repeat(15), "ab橋cd".repeat(30)] {
            let mut draft = Draft::default();
            draft.set(&text);
            for cursor in [0, 1, text.len() - 1, text.len()] {
                draft.cursor = cursor;
                assert_eq!(draft.display(200), (text.clone(), text[cursor..].width()));
            }
        }
    }

    #[test]
    fn a_wide_pane_keeps_the_byte_bound_even_when_the_draft_fits() {
        let cluster = "e\u{301}\u{302}";
        let text = cluster.repeat(130);
        let mut draft = Draft::default();
        draft.set(&text);
        assert_eq!(text.width(), 130);
        let (visible, after) = draft.display(200);
        assert_eq!(visible, cluster.repeat(WINDOW_SIDE_BYTES / cluster.len()));
        assert_eq!(after, 0);
        assert_eq!(draft.text, text);
    }

    #[test]
    fn a_long_draft_fills_spare_cells_before_the_caret() {
        let mut draft = Draft::default();
        draft.set("0123456789abcdef");
        draft.edit(key(KeyCode::Left, KeyModifiers::NONE));
        draft.edit(key(KeyCode::Left, KeyModifiers::NONE));
        assert_eq!(draft.display(10), ("789abcdef".to_owned(), 2));
        draft.set("012345橋漢字");
        draft.edit(key(KeyCode::Left, KeyModifiers::NONE));
        assert_eq!(draft.display(8), ("5橋漢字".to_owned(), 2));
    }

    #[test]
    fn line_and_word_cuts_restore_the_exact_removed_bytes() {
        let mut draft = Draft::default();
        let mut cut = String::new();
        let ctrl = |ch| key(KeyCode::Char(ch), KeyModifiers::CONTROL);
        let alt = |code| key(code, KeyModifiers::ALT);
        for (text, cursor, chord, removed) in [
            ("one\r\ntwo", 5, ctrl('u'), "\r\n"),
            ("one\ntwo", 3, ctrl('k'), "\n"),
            ("one two", 7, ctrl('w'), "two"),
            ("old new", 3, alt(KeyCode::Char('d')), " new"),
            ("old  新", 8, alt(KeyCode::Backspace), "新"),
        ] {
            draft.set(text);
            draft.cursor = cursor;
            draft.edit_with_cut(chord, &mut cut);
            assert_eq!(cut, removed);
            draft.edit_with_cut(ctrl('y'), &mut cut);
            assert_eq!(&*draft, text);
        }
        draft.clear();
        for code in [KeyCode::Backspace, KeyCode::Delete] {
            draft.edit_with_cut(key(code, KeyModifiers::NONE), &mut cut);
        }
        draft.edit_with_cut(ctrl('u'), &mut cut);
        assert_eq!(cut, "新");
        draft.edit_with_cut(ctrl('y'), &mut cut);
        draft.edit_with_cut(ctrl('y'), &mut cut);
        assert_eq!(&*draft, "新新");
    }

    #[test]
    fn paste_normalizes_newlines_and_the_viewport_does_not_overflow() {
        let mut draft = Draft::default();
        draft.insert("first\r\nsecond\rthird");
        assert_eq!(&*draft, "first\nsecond\nthird");
        draft.set(&"界".repeat(100));
        let (display, after) = draft.display(20);
        assert!(unicode_width::UnicodeWidthStr::width(display.as_str()) < 20);
        assert_eq!(after, 0);
        draft.edit(key(KeyCode::Home, KeyModifiers::NONE));
        draft.edit(key(KeyCode::Right, KeyModifiers::NONE));
        let (display, after) = draft.display(20);
        assert!(display.starts_with('界'));
        assert!(after > 0);
    }
}
