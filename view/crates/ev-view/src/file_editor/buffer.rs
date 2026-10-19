use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Snapshot {
    text: String,
    cursor: usize,
}

#[derive(Default)]
pub struct Buffer {
    pub text: String,
    pub cursor: usize,
    pub insert: bool,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    block: Option<Snapshot>,
    pending: String,
    goal: Option<usize>,
}

impl Buffer {
    pub fn new(text: String) -> Self {
        Self {
            text,
            ..Self::default()
        }
    }
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.text.clone(),
            cursor: self.cursor,
        }
    }
    fn restore(&mut self, s: Snapshot) {
        self.text = s.text;
        self.cursor = s.cursor;
        self.clamp();
    }
    pub fn clamp(&mut self) {
        self.cursor = self.cursor.min(self.text.len());
        while !self.text.is_char_boundary(self.cursor) {
            self.cursor -= 1;
        }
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
        self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1)
    }
    pub fn end(&self) -> usize {
        self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |i| self.cursor + i)
    }
    pub fn previous(&self) -> usize {
        self.text[..self.cursor]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }
    pub fn next(&self) -> usize {
        self.text[self.cursor..]
            .graphemes(true)
            .next()
            .map_or(self.cursor, |s| self.cursor + s.len())
    }
    pub fn enter(&mut self) {
        if !self.insert {
            self.block = Some(self.snapshot());
            self.insert = true;
        }
    }
    pub fn escape(&mut self) {
        let was_insert = self.insert;
        self.insert = false;
        self.pending.clear();
        if let Some(s) = self.block.take() {
            self.record(s);
        }
        if was_insert && self.cursor > self.start() {
            self.cursor = self.previous();
        }
    }
    fn record(&mut self, s: Snapshot) {
        if s.text != self.text {
            if self.undo.len() >= 100 {
                self.undo.remove(0);
            }
            self.undo.push(s);
            self.redo.clear();
        }
    }
    pub fn undo(&mut self, redo: bool) {
        let s = if redo {
            self.redo.pop()
        } else {
            self.undo.pop()
        };
        if let Some(s) = s {
            let now = self.snapshot();
            if redo {
                self.undo.push(now);
            } else {
                self.redo.push(now);
            }
            self.restore(s);
        }
    }
    pub fn goto(&mut self, line: usize) {
        self.cursor = self
            .text
            .match_indices('\n')
            .take(line.saturating_sub(1))
            .last()
            .map_or(0, |(i, _)| i + 1);
        if line <= 1 {
            self.cursor = 0;
        }
    }
    fn vertical(&mut self, down: bool) {
        let column = self.text[self.start()..self.cursor].graphemes(true).count();
        let column = *self.goal.get_or_insert(column);
        let start = if down {
            if self.end() == self.text.len() {
                return;
            }
            self.end() + 1
        } else {
            if self.start() == 0 {
                return;
            }
            self.text[..self.start() - 1]
                .rfind('\n')
                .map_or(0, |i| i + 1)
        };
        let line = self.text[start..].split('\n').next().unwrap_or("");
        self.cursor = start
            + line
                .grapheme_indices(true)
                .nth(column)
                .map_or(line.len(), |(i, _)| i);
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
        let start = self.start();
        let end = self.end();
        let range = if end < self.text.len() {
            start..end + 1
        } else if start > 0 {
            start - 1..end
        } else {
            start..end
        };
        self.text.replace_range(range.clone(), "");
        self.cursor = range.start;
    }
    fn prefix(&mut self, key: &str) {
        let pending = std::mem::take(&mut self.pending);
        match (pending.as_str(), key) {
            ("g", "g") => self.cursor = 0,
            ("d", "d") => self.delete_line(),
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
        if !matches!(key, "j" | "k") {
            self.goal = None;
        }
        if self.pending.starts_with(':') {
            return self.ex(key);
        }
        if !self.pending.is_empty() {
            let before = self.snapshot();
            self.prefix(key);
            self.record(before);
            self.clamp_normal();
            return false;
        }
        match key {
            "h" => self.cursor = self.previous().max(self.start()),
            "l" => self.cursor = self.next().min(self.end()),
            "j" => self.vertical(true),
            "k" => self.vertical(false),
            "0" => self.cursor = self.start(),
            "$" => self.cursor = self.end(),
            "w" => self.word(false),
            "b" => self.word(true),
            "G" => self.cursor = self.text.rfind('\n').map_or(0, |i| i + 1),
            "g" | "d" => self.pending = key.into(),
            "i" => self.enter(),
            "a" => {
                self.cursor = self.next().min(self.end());
                self.enter();
            }
            "o" | "O" => {
                self.enter();
                let at = if key == "o" { self.end() } else { self.start() };
                self.text.insert(at, '\n');
                self.cursor = at + usize::from(key == "o");
            }
            "x" => {
                let before = self.snapshot();
                let end = self.next().min(self.end());
                self.text.replace_range(self.cursor..end, "");
                self.record(before);
            }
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
        b.text.insert_str(0, "new ");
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
        b.text.insert_str(0, "new");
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
