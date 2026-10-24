//! UTF-8 composer editing. Network completions never own the draft.
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Clone, Debug, Default)]
pub(super) struct Draft {
    text: String,
    cursor: usize,
}

impl std::ops::Deref for Draft {
    type Target = str;
    fn deref(&self) -> &str {
        &self.text
    }
}

impl Draft {
    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }
    pub fn set(&mut self, text: &str) {
        text.clone_into(&mut self.text);
        self.cursor = self.text.len();
    }
    pub fn insert(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        self.text.insert_str(self.cursor, &text);
        self.cursor += text.len();
    }
    fn previous(&self) -> usize {
        self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(at, _)| at)
    }
    fn next(&self) -> usize {
        self.text[self.cursor..]
            .chars()
            .next()
            .map_or(self.cursor, |character| self.cursor + character.len_utf8())
    }
    fn word_left(&self) -> usize {
        let mut at = self.cursor;
        for (index, character) in self.text[..self.cursor].char_indices().rev() {
            if !character.is_whitespace() {
                at = index;
                break;
            }
            at = index;
        }
        for (index, character) in self.text[..at].char_indices().rev() {
            if character.is_whitespace() {
                break;
            }
            at = index;
        }
        at
    }
    fn word_right(&self) -> usize {
        let mut seen_word = false;
        for (offset, character) in self.text[self.cursor..].char_indices() {
            if character.is_whitespace() && seen_word {
                return self.cursor + offset;
            }
            seen_word |= !character.is_whitespace();
        }
        self.text.len()
    }
    fn erase(&mut self, start: usize, end: usize) {
        self.text.replace_range(start..end, "");
        self.cursor = start;
    }

    pub fn edit(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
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
            KeyCode::Home | KeyCode::Char('a') if ctrl || key.code == KeyCode::Home => {
                self.cursor = 0;
            }
            KeyCode::End | KeyCode::Char('e') if ctrl || key.code == KeyCode::End => {
                self.cursor = self.text.len();
            }
            KeyCode::Backspace if alt => self.erase(self.word_left(), self.cursor),
            KeyCode::Backspace => self.erase(self.previous(), self.cursor),
            KeyCode::Delete | KeyCode::Char('d') if ctrl || key.code == KeyCode::Delete => {
                self.erase(self.cursor, self.next());
            }
            KeyCode::Char('w') if ctrl => self.erase(self.word_left(), self.cursor),
            KeyCode::Char('u') if ctrl => self.erase(0, self.cursor),
            KeyCode::Char('k') if ctrl => self.erase(self.cursor, self.text.len()),
            KeyCode::Char('j') if ctrl => self.insert("\n"),
            KeyCode::Enter if alt || key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.insert("\n");
            }
            KeyCode::Char(character) if !ctrl => self.insert(&character.to_string()),
            _ => return false,
        }
        true
    }

    pub fn display(&self, width: usize) -> (String, usize) {
        use unicode_width::UnicodeWidthStr as _;
        let budget = width.saturating_sub(1);
        let mut start = self.cursor;
        let mut before = 0;
        let before_limit = if self.cursor < self.text.len() {
            budget / 2
        } else {
            budget
        };
        for (at, character) in self.text[..self.cursor].char_indices().rev() {
            let piece = piece(character);
            let columns = piece.width();
            if before + columns > before_limit {
                break;
            }
            before += columns;
            start = at;
        }
        let mut visible = self.text[start..self.cursor]
            .chars()
            .map(piece)
            .collect::<String>();
        let mut after = 0;
        for character in self.text[self.cursor..].chars() {
            let piece = piece(character);
            let columns = piece.width();
            if before + after + columns > budget {
                break;
            }
            after += columns;
            visible.push_str(&piece);
        }
        (visible, after)
    }
}

fn piece(character: char) -> String {
    match character {
        '\n' => "\\n".into(),
        '\t' => "    ".into(),
        character if character.is_control() => format!("\\u{{{:x}}}", u32::from(character)),
        character => character.to_string(),
    }
}

// retain the hard-ended logical lines so resize accounting includes wide glyphs.
#[derive(Clone, Debug)]
pub(super) struct Footprint {
    columns: usize,
    status: String,
    draft: String,
    cursor: usize,
}

impl Footprint {
    pub fn rows_above_cursor(self, columns: usize) -> usize {
        let columns = columns.max(1);
        if columns == self.columns {
            return 1;
        }
        let (status_row, _) = reflow(&self.status, columns, usize::MAX);
        let (draft_row, cursor_row) = reflow(&self.draft, columns, self.cursor);
        status_row + 1 + cursor_row.min(draft_row)
    }
}

// wide characters move as a unit when they do not fit the remaining cells.
fn reflow(text: &str, columns: usize, cursor: usize) -> (usize, usize) {
    use unicode_width::UnicodeWidthChar as _;
    let (mut row, mut col, mut cells, mut cursor_row) = (0, 0, 0, 0);
    for ch in text.chars() {
        let width = ch.width().unwrap_or(0).min(columns);
        if col + width > columns {
            row += 1;
            col = 0;
        }
        if cells <= cursor {
            cursor_row = row;
        }
        col += width;
        cells += width;
    }
    (row, cursor_row)
}

pub(super) struct Layout {
    pub status: String,
    pub prompt: String,
    pub draft: String,
    pub after: usize,
}

fn fit(text: &str, budget: usize) -> String {
    use unicode_width::UnicodeWidthChar as _;
    let mut used = 0;
    text.chars()
        .take_while(|ch| {
            used += ch.width().unwrap_or(0);
            used <= budget
        })
        .collect()
}

impl Layout {
    pub fn new(draft: &Draft, prompt: &str, status: &str, columns: usize) -> Self {
        use unicode_width::UnicodeWidthStr as _;
        // leave the last column untouched, including for the margin and prompt.
        let budget = columns.saturating_sub(1);
        let short = if prompt.starts_with("approve") {
            "y/N> "
        } else if prompt.starts_with("answer") {
            "?> "
        } else {
            "> "
        };
        let prompt = fit(
            if prompt.width() <= budget {
                prompt
            } else {
                short
            },
            budget,
        );
        let (visible, after) = draft.display(columns.saturating_sub(prompt.width()));
        let status = super::display_text(status).replace(['\n', '\t'], " ");
        Self {
            status: fit(&format!("  {status}"), budget).trim_end().to_owned(),
            prompt,
            draft: visible,
            after,
        }
    }

    pub fn footprint(&self, columns: usize) -> Footprint {
        use unicode_width::UnicodeWidthStr as _;
        let draft = self.prompt.width() + self.draft.width();
        Footprint {
            columns,
            status: self.status.clone(),
            draft: format!("{}{}", self.prompt, self.draft),
            cursor: draft - self.after,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn composer_lines_fit_even_at_degenerate_widths() {
        use unicode_width::UnicodeWidthStr as _;
        let mut draft = Draft::default();
        draft.set("hello 界 world\nnext");
        for columns in [0, 1, 2, 10, 14, 80] {
            for prompt in ["> ", "answer> ", "approve [y/N]> "] {
                let layout = Layout::new(&draft, prompt, "long status 界", columns);
                assert!(layout.status.width() <= columns.saturating_sub(1));
                assert!(layout.prompt.width() + layout.draft.width() <= columns.saturating_sub(1));
                assert!(layout.after <= layout.draft.width());
            }
        }
    }

    #[test]
    fn footprint_tracks_reflowed_status_and_cursor_in_middle_of_draft() {
        let footprint = Footprint {
            columns: 80,
            status: "s".repeat(70),
            draft: "d".repeat(60),
            cursor: 35,
        };
        assert_eq!(footprint.clone().rows_above_cursor(80), 1);
        assert_eq!(footprint.clone().rows_above_cursor(10), 10);
        assert_eq!(footprint.rows_above_cursor(100), 1);
        let empty = Footprint {
            columns: 80,
            status: String::new(),
            draft: String::new(),
            cursor: 0,
        };
        assert_eq!(empty.rows_above_cursor(1), 1);
        let boundary = Footprint {
            columns: 80,
            status: "s".repeat(20),
            draft: "d".repeat(20),
            cursor: 20,
        };
        assert_eq!(boundary.rows_above_cursor(10), 3);
        // six wide glyphs take three five-column rows, not ceil(12 / 5).
        let wide = Footprint {
            columns: 80,
            status: "界".repeat(6),
            draft: "draft".into(),
            cursor: 5,
        };
        assert_eq!(wide.rows_above_cursor(5), 3);
    }

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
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
