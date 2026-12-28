//! The Vim grammar of NORMAL and VISUAL mode: `[count] [operator [count]]
//! motion`, the single-key edits, and the `:` commands.
//!
//! See `docs/desk.md` for the supported keys.
//!
//! Everything a command deletes or yanks also goes to the system clipboard.
//! In VISUAL mode `d` `x` `y` `c` `s` act on the selection, `u` and `U`
//! change case, `J` joins, `gq` reflows to 80 columns and `r` replaces; a
//! block `c` repeats what is typed on every row when INSERT mode ends.
//!
//! The grammar follows the old editor's, with one deliberate difference: `p`
//! after a linewise yank (`yy`, `dd`) puts the line below the cursor's line,
//! as Vim does, where the old editor split the current line.

use std::ops::Range;

use ev_host::{Key, KeyEvent};

use crate::doc::{BlockInsert, Cx, DocEvent, Document, Mode, Visual, VisualKind, Yank, char_class};
use crate::grid::char_cols;

/// Counts stay bounded however long a key repeats.
const MAX_COUNT: usize = 1_000_000;
/// The goal column `$` leaves: the end of whatever line the cursor is on.
const LINE_END: usize = usize::MAX;
/// Width `gq` reflows to.
const REFLOW: usize = 80;

#[derive(Copy, Clone, PartialEq, Eq)]
enum Extent {
    Exclusive,
    Inclusive,
    Line,
    LineBeforeBoundary,
}

#[derive(Copy, Clone)]
struct Motion {
    to: usize,
    extent: Extent,
}

#[derive(Copy, Clone)]
pub(crate) struct CharFind {
    target: char,
    forward: bool,
    till: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum VimScroll {
    Lines(isize),
    HalfPage { down: bool, count: Option<usize> },
}

const CHAR_FIND_KEYS: [char; 4] = ['f', 'F', 't', 'T'];

fn motion_pending(key: &str) -> bool {
    matches!(key, "" | "g" | "f" | "F" | "t" | "T")
}

fn count_prefix(input: &str) -> (Option<usize>, &str) {
    if !input.starts_with(|c: char| matches!(c, '1'..='9')) {
        return (None, input);
    }
    let digits = input.bytes().take_while(u8::is_ascii_digit).count();
    let count = input[..digits].bytes().fold(0_usize, |n, d| {
        (n.saturating_mul(10) + usize::from(d - b'0')).min(MAX_COUNT)
    });
    (Some(count), &input[digits..])
}

impl Document {
    /// Gives the system clipboard's text for `p` and `P`.
    pub fn set_clipboard(&mut self, text: Option<&str>) {
        self.clip = text.map(str::to_owned);
    }

    /// A counted viewport command, applied by the editor once it has a view.
    pub(crate) fn vim_scroll(&mut self, k: &KeyEvent) -> Option<VimScroll> {
        let m = k.modifiers;
        if !m.ctrl()
            || m.alt()
            || m.meta()
            || self.mode == Mode::Insert
            || self.sel.is_some()
            || self.find.prompt.is_some()
        {
            return None;
        }
        let (count, rest) = count_prefix(&self.pending);
        if !rest.is_empty() {
            return None;
        }
        let key = k.key.base_char()?.to_ascii_lowercase();
        let scroll = match key {
            'e' | 'y' => {
                let n = isize::try_from(count.unwrap_or(1)).expect("bounded Vim count");
                VimScroll::Lines(if key == 'e' { n } else { -n })
            }
            'd' | 'u' => VimScroll::HalfPage {
                down: key == 'd',
                count,
            },
            _ => return None,
        };
        self.pending.clear();
        Some(scroll)
    }

    /// A key that may be a Vim command. Returns whether it was used.
    pub(crate) fn vim_input(&mut self, k: &KeyEvent, cx: &Cx) -> bool {
        if self.mode == Mode::Insert || self.sel.is_some() {
            return false;
        }
        let m = k.modifiers;
        let find_argument = self.awaiting_character_find();
        // some layouts need Option to type a brace or a find argument
        let brace = matches!(
            k.key,
            Key::Char {
                typed: '{' | '}',
                ..
            }
        );
        if m.meta() || (m.alt() && (m.ctrl() || !(brace || find_argument))) {
            return false;
        }
        let name = match k.key {
            Key::Enter => "enter".to_owned(),
            Key::Space => " ".to_owned(),
            Key::Backspace if self.pending.starts_with(':') => "backspace".to_owned(),
            Key::Char { base, .. } if m.ctrl() && base.is_ascii_alphabetic() => {
                format!("ctrl-{}", base.to_ascii_lowercase())
            }
            // the grammar has no other control key: it is the
            // application's (the viewer's Ctrl-` opens a terminal)
            Key::Char { .. } if m.ctrl() => return false,
            Key::Char { typed, .. } => typed.to_string(),
            _ => return false,
        };
        if let Some(text) = cx.clipboard {
            self.clip = Some(text.to_owned());
        }
        self.vim(&name);
        true
    }

    /// One key of the grammar, by name: a character, `enter`, `escape`,
    /// `backspace`, or `ctrl-` and a letter.
    pub fn vim(&mut self, key: &str) {
        self.clamp();
        let reveal = self.reveal;
        self.reveal = true;
        if self.prompt_input(key) {
            return;
        }
        if key == "escape" {
            let visible = self.find.visible;
            self.escape();
            if visible {
                self.hide_find();
            }
            return;
        }
        if self.pending.starts_with(':') {
            self.ex(key);
            return;
        }
        if self.search_command(key) {
            return;
        }
        if key == "enter" && self.visual.is_none() && self.pending.is_empty() {
            if !self.read_only {
                self.events.push(DocEvent::Save);
            }
            return;
        }
        self.dispatch(key);
        if !self.pending.is_empty() && count_prefix(&self.pending).1.is_empty() {
            // a count alone does not move a viewport scrolled away from the cursor
            self.reveal = reveal;
        }
        self.clamp_normal();
    }

    /// Types a string as keys, for tests and demos: one command per
    /// character, `<esc>`, `<cr>` and `<c-r>` for the named keys.
    pub fn vim_keys(&mut self, keys: &str) {
        let mut rest = keys;
        while !rest.is_empty() {
            let (name, len) = if let Some(r) = rest.strip_prefix("<esc>") {
                ("escape".to_owned(), rest.len() - r.len())
            } else if let Some(r) = rest.strip_prefix("<cr>") {
                ("enter".to_owned(), rest.len() - r.len())
            } else if let Some(r) = rest.strip_prefix("<c-") {
                let c = r.chars().next().unwrap_or('r');
                (format!("ctrl-{c}"), 5)
            } else {
                let c = rest.chars().next().unwrap_or(' ');
                (c.to_string(), c.len_utf8())
            };
            if self.mode == Mode::Insert && name != "escape" {
                // typed text: what the input method would deliver
                if name == "enter" {
                    let nl = self.newline();
                    self.type_text(nl);
                } else {
                    self.type_text(&name);
                }
            } else {
                self.vim(&name);
            }
            rest = &rest[len..];
        }
    }

    /// Inserts `text` at the cursor in INSERT mode, as typing does.
    pub fn type_text(&mut self, text: &str) {
        self.text_event(
            &ev_host::TextEvent::Commit(text.to_owned()),
            &Cx {
                clipboard: None,
                now: ev_host::Time::default(),
            },
        );
    }

    fn search_command(&mut self, key: &str) -> bool {
        if self.mode == Mode::Insert {
            return false;
        }
        if !self.pending.is_empty() {
            return false;
        }
        match key {
            "/" => self.begin_prompt(),
            "n" | "N" if !self.find.committed.is_empty() || !self.find.query.is_empty() => {
                self.find_step(key == "N");
            }
            " " if self.visual.is_none() => self.hide_find(),
            _ => return false,
        }
        true
    }

    fn dispatch(&mut self, key: &str) {
        if self.read_only && Self::edits_text(key) && !self.awaiting_character_find() {
            self.pending.clear();
            return;
        }
        if let Some(prefix) = self.pending.strip_suffix('r') {
            let (count, _) = count_prefix(prefix);
            self.pending.clear();
            self.replace_char(key, count.unwrap_or(1));
            return;
        }
        let mut input = std::mem::take(&mut self.pending);
        input.push_str(key);
        let (count, rest) = count_prefix(&input);
        if rest == "r" || motion_pending(rest) {
            self.pending = input;
        } else if self.visual_command(rest) {
            // a visual operation has its own undo step
        } else if self.visual.is_some() && matches!(rest, "p" | "P") {
            let keep = rest == "P";
            self.paste_over(keep, count.unwrap_or(1));
        } else if let Some(op) = rest.chars().next().filter(|c| "dcy".contains(*c))
            && !rest.starts_with("ctrl-")
        {
            let (op_rest, input) = (rest[1..].to_owned(), input.clone());
            self.operator_input(op, &op_rest, count, &input);
        } else {
            let rest = rest.to_owned();
            // the edit moves the text under the selection's offsets
            if self.visual.is_some() && Self::edits_text(&rest) {
                self.clear_visual();
            }
            self.normal(&rest, count);
        }
    }

    fn awaiting_character_find(&self) -> bool {
        !self.pending.starts_with(':') && self.pending.ends_with(CHAR_FIND_KEYS)
    }

    /// Whether a key starts a command that changes the text: a read-only
    /// document drops those.
    fn edits_text(key: &str) -> bool {
        matches!(
            key,
            "i" | "a"
                | "I"
                | "A"
                | "o"
                | "O"
                | "x"
                | "s"
                | "D"
                | "C"
                | "S"
                | "J"
                | "p"
                | "P"
                | "u"
                | "U"
                | "d"
                | "c"
                | "r"
                | "ctrl-r"
        )
    }

    fn operator_input(&mut self, op: char, rest: &str, count: Option<usize>, input: &str) {
        let (after, motion) = count_prefix(rest);
        if motion_pending(motion) {
            self.pending = input.into();
            return;
        }
        let n = count
            .unwrap_or(1)
            .saturating_mul(after.unwrap_or(1))
            .min(MAX_COUNT);
        let repeated = motion.len() == 1 && motion.starts_with(op);
        let result = if repeated {
            let line = (self.line() + n - 1).min(self.last_line());
            Some(Motion {
                // a yank leaves the cursor where it is
                to: self.buf.line_start(line).max(self.cursor),
                extent: Extent::Line,
            })
        } else {
            self.motion(
                motion,
                (count.is_some() || after.is_some()).then_some(n),
                Some(op),
            )
        };
        if let Some(result) = result {
            self.operate(op, result);
        }
    }

    fn normal(&mut self, key: &str, count: Option<usize>) {
        if !matches!(key, "j" | "k") {
            self.goal = None;
        }
        if let Some(motion) = self.motion(key, count, None) {
            self.cursor = motion.to;
            if key == "$" {
                self.goal = Some(LINE_END);
            }
            return;
        }
        let n = count.unwrap_or(1);
        match key {
            "v" => self.toggle_visual(VisualKind::Char),
            "V" => self.toggle_visual(VisualKind::Line),
            "ctrl-v" => self.toggle_visual(VisualKind::Block),
            "enter" => self.clear_visual(),
            "i" | "a" | "I" | "A" => self.insert_at(key),
            "o" | "O" => self.open_line(key == "o"),
            "x" | "s" => {
                let to = self.forward_chars(self.cursor, n);
                self.operate(
                    if key == "s" { 'c' } else { 'd' },
                    Motion {
                        to,
                        extent: Extent::Exclusive,
                    },
                );
            }
            "D" | "C" => {
                if let Some(m) = self.motion("$", count, None) {
                    self.operate(if key == "C" { 'c' } else { 'd' }, m);
                }
            }
            "J" => {
                let first = self.line();
                let last = first.saturating_add(n.max(2) - 1).min(self.last_line());
                self.join_lines(first, last);
            }
            "S" => self.operator_input('c', "c", count, ""),
            "u" => self.undo(),
            "ctrl-r" => self.redo(),
            "p" | "P" => self.paste(key == "p", n),
            ":" => self.pending = ":".into(),
            _ => {}
        }
    }

    // --- ex ---

    fn ex(&mut self, key: &str) {
        match key {
            "enter" => {
                let event = match self.pending.as_str() {
                    ":w" => Some(DocEvent::Save),
                    ":q" | ":quit" => Some(DocEvent::Quit),
                    ":wq" | ":wq!" | ":x" | ":exit" => Some(DocEvent::SaveAndQuit),
                    ":q!" | ":quit!" => Some(DocEvent::ForceQuit),
                    _ => None,
                };
                self.pending.clear();
                if let Some(e) = event {
                    self.events.push(e);
                }
            }
            "backspace" => {
                self.pending.pop();
            }
            _ => {
                if key.chars().count() == 1 && self.pending.len() < 128 {
                    self.pending.push_str(key);
                }
            }
        }
    }

    // --- insert ---

    fn insert_at(&mut self, key: &str) {
        self.cursor = match key {
            "a" => self
                .buf
                .next_boundary(self.cursor)
                .min(self.buf.end_of_line(self.cursor)),
            "I" => self.first_nonblank(self.line()),
            "A" => self.buf.end_of_line(self.cursor),
            _ => self.cursor,
        };
        self.enter_insert();
    }

    fn open_line(&mut self, below: bool) {
        self.enter_insert();
        let at = if below {
            self.buf.end_of_line(self.cursor)
        } else {
            self.buf.start_of_line(self.cursor)
        };
        let nl = self.newline();
        self.splice(at..at, nl);
        self.cursor = if below { at + nl.len() } else { at };
    }

    fn first_nonblank(&self, line: usize) -> usize {
        let start = self.buf.line_start(line);
        let end = self.buf.line_end(line);
        let mut at = start;
        while at < end {
            match self.buf.char_at(at) {
                // a byte order mark stays the first thing in the file
                Some(c) if c.is_whitespace() || c == '\u{feff}' => {
                    at = self.buf.next_boundary(at);
                }
                _ => break,
            }
        }
        at
    }

    // --- motions ---

    fn motion(
        &mut self,
        key: &str,
        count: Option<usize>,
        operator: Option<char>,
    ) -> Option<Motion> {
        let n = count.unwrap_or(1);
        let line = self.line();
        let (to, extent) = match key {
            "h" => (self.backward_chars(self.cursor, n), Extent::Exclusive),
            "l" => (self.forward_chars(self.cursor, n), Extent::Exclusive),
            "j" | "k" => return self.vertical_motion(key == "j", n, operator.is_some()),
            "0" => (self.buf.start_of_line(self.cursor), Extent::Exclusive),
            "^" => (self.first_nonblank(line), Extent::Exclusive),
            "$" => {
                let row = line.saturating_add(n - 1).min(self.last_line());
                let (start, end) = (self.buf.line_start(row), self.buf.line_end(row));
                (self.buf.prev_boundary(end).max(start), Extent::Inclusive)
            }
            "gg" | "G" => {
                let row = count.map_or(if key == "G" { self.last_line() } else { 0 }, |n| {
                    (n - 1).min(self.last_line())
                });
                (self.first_nonblank(row), Extent::Line)
            }
            "w" | "b" | "e" => return Some(self.word_motion(key, n, operator)),
            "{" | "}" => return self.paragraph_motion(key == "}", n),
            "%" => return self.delimiter_motion(count),
            _ => return self.character_motion(key, n),
        };
        Some(Motion { to, extent })
    }

    fn delimiter_motion(&self, count: Option<usize>) -> Option<Motion> {
        if let Some(percent) = count {
            if percent > 100 {
                return None;
            }
            let line = self.buf.line_count().checked_mul(percent)?.div_ceil(100) - 1;
            return Some(Motion {
                to: self.first_nonblank(line),
                extent: Extent::Line,
            });
        }
        Some(Motion {
            to: self.matching_delimiter()?,
            extent: Extent::Inclusive,
        })
    }

    fn matching_delimiter(&self) -> Option<usize> {
        let mut bytes = self.buf.bytes_at(self.cursor);
        let rest = self.buf.end_of_line(self.cursor) - self.cursor;
        let (offset, delimiter) = bytes
            .by_ref()
            .take(rest)
            .enumerate()
            .find(|&(_, b)| b"()[]{}".contains(&b))?;
        let origin = self.cursor + offset;
        let (partner, forward) = match delimiter {
            b'(' => (b')', true),
            b'[' => (b']', true),
            b'{' => (b'}', true),
            b')' => (b'(', false),
            b']' => (b'[', false),
            b'}' => (b'{', false),
            _ => unreachable!("only delimiters are selected"),
        };
        if !forward {
            bytes = self.buf.bytes_at(origin);
            bytes.reverse();
        }
        let mut depth = 1_usize;
        let start_quotes = self.double_quote_state(origin);
        let starts_in_string = start_quotes == Some(true);
        let mut in_string = starts_in_string;
        let mut line_has_balanced_quotes = Some(start_quotes.is_some());
        let mut scan = bytes.enumerate();
        loop {
            let (i, byte) = scan.next()?;
            let at = if forward {
                origin + i + 1
            } else {
                origin - i - 1
            };
            match byte {
                b'\n' => {
                    if starts_in_string {
                        return None;
                    }
                    in_string = false;
                    line_has_balanced_quotes = None;
                }
                b'"' if !self.quote_is_escaped(at) => {
                    let balanced = line_has_balanced_quotes
                        .get_or_insert_with(|| self.double_quote_state(at).is_some());
                    if *balanced {
                        if starts_in_string {
                            return None;
                        }
                        in_string = !in_string;
                    }
                }
                b'\'' if !in_string => {
                    if let Some(tail) = self.character_literal_tail(at, forward) {
                        scan.nth(tail - 1);
                    }
                }
                _ if in_string != starts_in_string => {}
                _ if byte == delimiter => depth += 1,
                _ if byte == partner => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(self.buf.floor_boundary(at));
                    }
                }
                _ => {}
            }
        }
    }

    /// Whether the offset is inside a double-quoted string. An unpaired
    /// quote leaves the line as ordinary text in either direction.
    fn double_quote_state(&self, at: usize) -> Option<bool> {
        let start = self.buf.start_of_line(at);
        let end = self.buf.end_of_line(at);
        let mut bytes = self.buf.bytes_at(start).take(end - start).enumerate();
        let mut inside = false;
        let mut inside_at = false;
        while let Some((i, byte)) = bytes.next() {
            match byte {
                b'"' => {
                    inside = !inside;
                    if start + i < at {
                        inside_at = inside;
                    }
                }
                b'\\' => {
                    bytes.next();
                }
                b'\'' if !inside => {
                    if let Some(tail) = self.character_literal_tail(start + i, true) {
                        bytes.nth(tail - 1);
                    }
                }
                _ => {}
            }
        }
        (!inside).then_some(inside_at)
    }

    fn quote_is_escaped(&self, mut at: usize) -> bool {
        let mut escaped = false;
        while at > 0 && self.buf.byte(at - 1) == Some(b'\\') {
            escaped = !escaped;
            at -= 1;
        }
        escaped
    }

    /// Extra bytes of a complete single-character literal in scan order.
    fn character_literal_tail(&self, at: usize, forward: bool) -> Option<usize> {
        let peek = |i| {
            if forward {
                at.checked_add(i)
            } else {
                at.checked_sub(i)
            }
            .and_then(|offset| self.buf.byte(offset))
        };
        let escape = if forward { 1 } else { 2 };
        let tail = if peek(escape) == Some(b'\\') { 3 } else { 2 };
        let body = if forward { tail - 1 } else { 1 };
        (peek(tail) == Some(b'\'') && !matches!(peek(body), Some(b'\r' | b'\n'))).then_some(tail)
    }

    fn character_motion(&mut self, key: &str, n: usize) -> Option<Motion> {
        let repeat = matches!(key, ";" | ",");
        let find = if repeat {
            self.char_find?
        } else {
            let mut keys = key.chars();
            let command = keys.next()?;
            if !CHAR_FIND_KEYS.contains(&command) {
                return None;
            }
            let target = keys.next()?;
            if keys.next().is_some() {
                return None;
            }
            let find = CharFind {
                target,
                forward: command.is_ascii_lowercase(),
                till: matches!(command, 't' | 'T'),
            };
            self.char_find = Some(find);
            find
        };
        let forward = find.forward ^ (key == ",");
        let (from, len) = if forward {
            let end = self.buf.end_of_line(self.cursor);
            let from = self.buf.next_boundary(self.cursor).min(end);
            (from, end - from)
        } else {
            (
                self.cursor,
                self.cursor - self.buf.start_of_line(self.cursor),
            )
        };
        let mut bytes = self.buf.bytes_at(from);
        if !forward {
            bytes.reverse();
        }
        // a single till repeat skips the adjacent match if it would not move
        let skip = repeat && find.till && n == 1;
        let adjacent = if forward {
            from
        } else {
            self.buf.prev_boundary(from)
        };
        let first = find.target.encode_utf8(&mut [0; 4]).as_bytes()[0];
        let at = bytes
            .take(len)
            .enumerate()
            .filter_map(|(i, byte)| {
                let at = if forward { from + i } else { from - i - 1 };
                (byte == first
                    && !(skip && at == adjacent)
                    && (find.target.is_ascii() || self.buf.char_at(at) == Some(find.target))
                    && self.buf.is_boundary(at))
                .then_some(at)
            })
            .nth(n - 1)?;
        let to = match (forward, find.till) {
            (true, true) => self.buf.prev_boundary(at),
            (false, true) => self.buf.next_boundary(at),
            (_, false) => at,
        };
        let extent = if forward {
            Extent::Inclusive
        } else {
            Extent::Exclusive
        };
        Some(Motion { to, extent })
    }

    fn paragraph_motion(&self, forward: bool, n: usize) -> Option<Motion> {
        let empty = |line| self.buf.line_start(line) == self.buf.line_end(line);
        let mut line = self.line();
        let edge = if forward { self.last_line() } else { 0 };
        let step = if forward { 1 } else { -1 };
        let mut extent = Extent::Exclusive;
        let mut to = self.cursor;
        for i in 0..n {
            let mut crossed_text = !empty(line);
            while line != edge {
                line = line.saturating_add_signed(step);
                if empty(line) {
                    if crossed_text {
                        break;
                    }
                } else {
                    crossed_text = true;
                }
            }
            to = self.buf.line_start(line);
            if line == edge && !(crossed_text && empty(line)) {
                if i + 1 < n {
                    return None;
                }
                if forward && !empty(line) {
                    to = self.clamp_line_end(self.buf.line_end(line));
                    extent = Extent::Inclusive;
                }
            }
        }
        Some(Motion { to, extent })
    }

    fn vertical_motion(&mut self, down: bool, n: usize, operator: bool) -> Option<Motion> {
        let line = self.line();
        let target = if down {
            line.saturating_add(n).min(self.last_line())
        } else {
            line.saturating_sub(n)
        };
        // an operator at the edge must not delete the current line
        if operator && target == line {
            return None;
        }
        let goal = self.goal.unwrap_or_else(|| self.block_goal());
        self.goal = Some(goal);
        let to = self.offset_at_col(target, goal);
        Some(Motion {
            to: if operator {
                to
            } else {
                self.clamp_line_end(to)
            },
            extent: Extent::Line,
        })
    }

    /// The display column vertical motions aim for from the cursor.
    fn block_goal(&self) -> usize {
        self.display_col(self.cursor)
    }

    /// In NORMAL mode a motion lands on a character, not past the line.
    fn clamp_line_end(&self, at: usize) -> usize {
        let line = self.buf.line_of(at);
        let (start, end) = (self.buf.line_start(line), self.buf.line_end(line));
        if at >= end && end > start {
            self.buf.prev_boundary(end).max(start)
        } else {
            at
        }
    }

    fn word_motion(&mut self, key: &str, n: usize, operator: Option<char>) -> Motion {
        let change_word = key == "w"
            && operator == Some('c')
            && self
                .buf
                .char_at(self.cursor)
                .is_some_and(|c| !c.is_whitespace());
        let inclusive = key == "e" || change_word;
        let mut at = self.cursor;
        for i in 0..n {
            let old = at;
            if inclusive {
                at = self.word_end_from(at, change_word && i == 0);
            } else if key == "b" {
                at = self.word_back_from(at);
            } else {
                at = self.word_forward_from(at);
            }
            if key == "w" && operator.is_some() && !inclusive && i + 1 == n {
                // the last word of an operator stops at the line's end, and
                // an empty line is a word up to the next line
                let end = self.buf.end_of_line(old);
                if self.buf.line_of(at) > self.buf.line_of(old) {
                    at = if old < end {
                        end
                    } else {
                        self.buf.next_boundary(end)
                    };
                }
            }
            if at == old && !(change_word && i == 0) {
                break;
            }
        }
        Motion {
            to: at,
            extent: if inclusive {
                Extent::Inclusive
            } else {
                Extent::Exclusive
            },
        }
    }

    /// The class of the cluster that starts at `at`: its first scalar's, so
    /// a mark or a joiner never starts a word of its own.
    fn class_at(&self, at: usize) -> Option<u8> {
        self.buf.char_at(at).map(char_class)
    }

    /// The start of the cluster before `at`.
    fn cluster_before(&self, at: usize) -> Option<usize> {
        (at > 0).then(|| self.buf.prev_boundary(at))
    }

    /// Whether an empty line starts at `at`: a word of its own to `w` and
    /// `b`.
    fn empty_line_at(&self, at: usize) -> bool {
        // the byte first: a long run of spaces asks at each of them
        matches!(self.buf.byte(at), Some(b'\n' | b'\r'))
            && self.buf.start_of_line(at) == at
            && self.buf.end_of_line(at) == at
    }

    /// The start of the next word: past the current run and the space after
    /// it, up to an empty line; the end of the text at the last word. Every
    /// step is a cluster, so the result is on a boundary.
    fn word_forward_from(&self, from: usize) -> usize {
        let len = self.buf.len();
        let mut at = from;
        if let Some(k) = self.class_at(at).filter(|k| *k != 0) {
            while self.class_at(at) == Some(k) {
                at = self.buf.next_boundary(at);
            }
        }
        while at < len && self.class_at(at) == Some(0) && (at == from || !self.empty_line_at(at)) {
            at = self.buf.next_boundary(at);
        }
        at
    }

    fn word_back_from(&self, from: usize) -> usize {
        let mut at = from;
        while let Some(s) = self.cluster_before(at) {
            if self.class_at(s) != Some(0) {
                break;
            }
            at = s;
            if self.empty_line_at(at) {
                return at;
            }
        }
        if let Some(k) = self.cluster_before(at).and_then(|s| self.class_at(s)) {
            while let Some(s) = self.cluster_before(at) {
                if self.class_at(s) != Some(k) {
                    break;
                }
                at = s;
            }
        }
        at
    }

    /// The last cluster of the current or next word.
    fn word_end_from(&self, from: usize, include_current: bool) -> usize {
        let len = self.buf.len();
        let mut at = from;
        if !include_current {
            at = self.buf.next_boundary(at);
        }
        while at < len && self.class_at(at) == Some(0) {
            at = self.buf.next_boundary(at);
        }
        let Some(k) = self.class_at(at) else {
            return self.buf.prev_boundary(len).max(from);
        };
        let mut last = at;
        while self.class_at(at) == Some(k) {
            last = at;
            at = self.buf.next_boundary(at);
        }
        last
    }

    // --- operators ---

    fn operate(&mut self, op: char, motion: Motion) {
        // vertical motions aim from where the operator leaves the cursor
        self.goal = None;
        let mut range = self.cursor.min(motion.to)..self.cursor.max(motion.to);
        let mut extent = motion.extent;
        let (first, mut last) = (self.buf.line_of(range.start), self.buf.line_of(range.end));
        if extent == Extent::Exclusive && first != last && range.end == self.buf.line_start(last) {
            // an edge at column zero leaves the line break before it out of
            // the edit, unless whole lines are in it
            if range.start <= self.first_nonblank(first) {
                extent = Extent::LineBeforeBoundary;
            } else {
                range.end = self.buf.line_end(last - 1);
            }
            last -= 1;
        } else if op == 'd' && extent != Extent::Line && first != last {
            let after = match extent {
                Extent::Inclusive => self.buf.next_boundary(range.end),
                _ => range.end,
            };
            let end = self.buf.line_end(last);
            if range.start <= self.first_nonblank(first)
                && self
                    .buf
                    .bytes_at(after)
                    .take(end.saturating_sub(after))
                    .all(|b| matches!(b, b' ' | b'\t'))
            {
                // a delete that leaves no word of its lines takes the lines
                extent = Extent::Line;
            }
        }
        let linewise = matches!(extent, Extent::Line | Extent::LineBeforeBoundary);
        match extent {
            Extent::Line => {
                range.start = self.buf.line_start(first);
                range.end = self.buf.line_start(last + 1);
            }
            Extent::LineBeforeBoundary => {
                range.start = self.buf.start_of_line(range.start);
            }
            Extent::Inclusive => {
                let end = self.buf.end_of_line(range.end);
                range.end = self.buf.next_boundary(range.end).min(end);
            }
            Extent::Exclusive => {}
        }
        if linewise && !self.buf.is_empty() {
            self.set_yank(self.whole_lines(first, last), true);
        } else if !range.is_empty() {
            let text = self.buf.slice(range.clone()).into_owned();
            self.set_yank(text, false);
        }
        if op == 'y' {
            if !range.is_empty() && motion.to < self.cursor {
                self.cursor = motion.to;
            }
            return;
        }
        if linewise {
            range = self.line_edit_range(first, last, op);
        }
        if op == 'c' {
            self.enter_insert();
            self.splice(range.clone(), "");
            self.cursor = range.start;
        } else {
            self.change(|d| {
                d.splice(range.clone(), "");
                d.cursor = if linewise {
                    d.first_nonblank(d.buf.line_of(range.start))
                } else {
                    range.start
                };
            });
        }
    }

    fn set_yank(&mut self, text: String, linewise: bool) {
        self.copy = Some(text.clone());
        self.yank = Some(Yank { text, linewise });
    }

    /// The text of the lines `first..=last`, as a yank of whole lines keeps
    /// it: a paste drops one final line end, so an empty last line of the file
    /// gets one.
    fn whole_lines(&self, first: usize, last: usize) -> String {
        let end = self.buf.line_start(last + 1);
        let mut text = self.buf.slice(self.buf.line_start(first)..end).into_owned();
        if self.buf.line_start(last) == end {
            text.push_str(self.newline());
        }
        text
    }

    /// What an edit of the lines `first..=last` removes: a `c` keeps the last
    /// one's terminator, and a `d` up to the last line of the file takes the
    /// terminator before them.
    fn line_edit_range(&self, first: usize, last: usize, op: char) -> Range<usize> {
        let start = self.buf.line_start(first);
        if op == 'c' {
            start..self.buf.line_end(last)
        } else if last == self.last_line() && first > 0 {
            self.buf.line_end(first - 1)..self.buf.line_end(last)
        } else {
            start..self.buf.line_start(last + 1)
        }
    }

    // --- paste, join, replace ---

    /// What a paste inserts, in the document's line ends, and whether it
    /// is whole lines.
    fn paste_text(&self) -> Option<(String, bool)> {
        let own = self.yank.as_ref();
        let text = match (&self.clip, own) {
            (Some(c), _) if !c.is_empty() => c,
            (_, Some(y)) => &y.text,
            _ => return None,
        };
        let linewise = own.is_some_and(|y| y.linewise && y.text == *text);
        let text = text.replace("\r\n", "\n");
        let nl = self.newline();
        let text = if nl == "\n" {
            text
        } else {
            text.replace('\n', nl)
        };
        Some((text, linewise))
    }

    /// Replaces the VISUAL selection with `n` copies of the paste, in one
    /// undo step. What it replaced is the next paste unless `keep`.
    fn paste_over(&mut self, keep: bool, n: usize) {
        let (Some((text, linewise)), Some(kind)) =
            (self.paste_text(), self.visual.as_ref().map(|v| v.kind))
        else {
            return self.clear_visual();
        };
        let replaced = self.visual_text();
        let ranges = self.visual_ranges();
        let ends_line = self.buf.line_of(self.visual_end()) < self.last_line();
        self.clear_visual();
        let nl = self.newline();
        let lines = kind == VisualKind::Line;
        let at = ranges[0].start;
        let block = if lines || linewise {
            let body = text.strip_suffix(nl).unwrap_or(&text);
            let block = vec![body; n.max(1)].join(nl);
            match (lines, ends_line) {
                (true, true) => format!("{block}{nl}"),
                (true, false) => block,
                (false, _) => format!("{nl}{block}{nl}"),
            }
        } else {
            text.repeat(n.max(1))
        };
        // a word goes into every row of a block, lines go in once
        let every_row = !linewise && !text.contains('\n');
        // a row that ends before the block has nothing in it, but at the
        // margin every row starts in it
        let margin = at == self.buf.start_of_line(at);
        // undo goes back to where the selection began
        self.cursor = at;
        self.change(|d| {
            for (row, range) in ranges.iter().enumerate().rev() {
                let reached = margin || !range.is_empty();
                let new = if row == 0 || every_row && reached {
                    &*block
                } else {
                    ""
                };
                d.splice(range.clone(), new);
            }
            d.cursor = if lines || linewise {
                let first = if lines { at } else { at + nl.len() };
                d.first_nonblank(d.buf.line_of(first))
            } else {
                d.buf.prev_boundary(at + block.len()).max(at)
            };
        });
        if let Some(replaced) = replaced.filter(|_| !keep) {
            self.set_yank(replaced, lines);
        }
    }

    fn paste(&mut self, after: bool, n: usize) {
        let Some((text, linewise)) = self.paste_text() else {
            return;
        };
        let nl = self.newline();
        let n = n.max(1);
        if linewise {
            let body = text.strip_suffix(nl).unwrap_or(&text);
            let block = vec![body; n].join(nl);
            let line = self.line();
            let next = self.buf.line_start(line + 1);
            let (at, insert, first_line_at) = if !after {
                let at = self.buf.line_start(line);
                (at, format!("{block}{nl}"), at)
            } else if line == self.last_line() {
                // the last line has no terminator: add one first
                (next, format!("{nl}{block}"), next + nl.len())
            } else {
                (next, format!("{block}{nl}"), next)
            };
            self.change(|d| {
                d.splice(at..at, &insert);
                d.cursor = first_line_at;
            });
            self.cursor = self.first_nonblank(self.buf.line_of(first_line_at));
        } else {
            let at = if after {
                self.buf
                    .next_boundary(self.cursor)
                    .min(self.buf.end_of_line(self.cursor))
            } else {
                self.cursor
            };
            let block = text.repeat(n);
            self.change(|d| {
                d.splice(at..at, &block);
                d.cursor = d.buf.prev_boundary(at + block.len()).max(at);
            });
        }
    }

    fn join_lines(&mut self, first: usize, last: usize) {
        if first == last {
            return;
        }
        let start = self.buf.line_start(first);
        let join = self.buf.line_end(first);
        let end = self.buf.line_end(last);
        let mut joined = self.buf.slice(start..join).into_owned();
        for line in first + 1..=last {
            let text = self
                .buf
                .slice(self.buf.line_start(line)..self.buf.line_end(line));
            let content = text.trim_start_matches(char::is_whitespace);
            if !content.is_empty()
                && !content.starts_with(')')
                && joined
                    .chars()
                    .next_back()
                    .is_some_and(|c| !c.is_whitespace())
            {
                joined.push(' ');
            }
            joined.push_str(content);
        }
        // the cursor goes where the lines were joined
        let cursor = self
            .buf
            .floor_boundary(start + (join - start).min(joined.len()));
        self.change(|d| {
            d.splice(start..end, &joined);
            d.cursor = cursor;
        });
    }

    fn replace_char(&mut self, key: &str, n: usize) {
        if key.chars().count() != 1 || key.chars().any(char::is_control) {
            return;
        }
        let ranges: Vec<Range<usize>> = if self.visual.is_some() {
            self.visual_ranges()
        } else {
            let end = self.forward_chars(self.cursor, n);
            // too few characters: nothing happens
            let mut count = 0;
            let mut at = self.cursor;
            while at < end {
                at = self.buf.next_boundary(at);
                count += 1;
            }
            if count != n {
                return;
            }
            vec![self.cursor..end]
        };
        let visual = self.visual.is_some();
        let first = ranges.first().map_or(self.cursor, |r| r.start);
        self.clear_visual();
        self.cursor = first;
        let key = key.to_owned();
        self.change(|d| {
            for range in ranges.into_iter().rev() {
                let old = d.buf.slice(range.clone()).into_owned();
                let mut new = String::new();
                let mut at = 0;
                while at < old.len() {
                    let g = {
                        let next = d.buf.next_boundary(range.start + at) - range.start;
                        &old[at..next.min(old.len())]
                    };
                    if g.contains('\n') || g.contains('\r') {
                        new.push_str(g);
                    } else {
                        new.push_str(&key);
                    }
                    at += g.len().max(1);
                }
                d.splice(range, &new);
            }
            d.cursor = first;
        });
        if !visual {
            // the cursor ends on the last replaced character
            self.cursor = first + key.len() * (n - 1);
        }
    }

    // --- visual ---

    pub(crate) fn clear_visual(&mut self) {
        self.visual = None;
        if matches!(self.mode, Mode::Visual(_)) {
            self.mode = Mode::Normal;
        }
        self.goal = None;
        self.pending.clear();
    }

    fn toggle_visual(&mut self, kind: VisualKind) {
        if self.visual.as_ref().is_some_and(|v| v.kind == kind) {
            self.clear_visual();
        } else if let Some(v) = &mut self.visual {
            v.kind = kind;
            self.mode = Mode::Visual(kind);
        } else {
            let cols = self.columns_at(self.cursor);
            self.visual = Some(Visual {
                kind,
                anchor: self.cursor,
                cols,
            });
            self.mode = Mode::Visual(kind);
        }
    }

    /// The display columns the cluster at `at` covers.
    fn columns_at(&self, at: usize) -> Range<usize> {
        let col = self.display_col(at);
        let end = self.buf.next_boundary(at);
        col..self.cluster_end_col(at, end, col).max(col + 1)
    }

    /// The column after the cluster `at..end` that starts at column `col`.
    fn cluster_end_col(&self, at: usize, end: usize, col: usize) -> usize {
        self.buf
            .slice(at..end)
            .chars()
            .fold(col, |c, ch| c + char_cols(ch, c))
    }

    fn block_columns(&self, v: &Visual) -> Range<usize> {
        if self.goal == Some(LINE_END) {
            // every row to its own end; a shorter cursor line widens the block
            let end = self.display_col(self.buf.end_of_line(self.cursor));
            return v.cols.start.min(end)..LINE_END;
        }
        let col = self.goal.unwrap_or_else(|| self.display_col(self.cursor));
        v.cols.start.min(col)..v.cols.end.max(col + 1)
    }

    /// The bytes of `line` that lie in display columns `left..right`; an
    /// empty range at the line's end for a line that ends before them.
    fn block_range(&self, line: usize, left: usize, right: usize) -> Range<usize> {
        let (start, end) = (self.buf.line_start(line), self.buf.line_end(line));
        let mut range = end..end;
        let mut col = 0;
        let mut at = start;
        // whole clusters: one that touches the columns is all in the block
        while at < end && col < right {
            let next_at = self.buf.next_boundary(at).min(end);
            let next = self.cluster_end_col(at, next_at, col);
            if next > left {
                range.start = range.start.min(at);
                range.end = next_at;
            }
            col = next;
            at = next_at;
        }
        range
    }

    /// The later end of the VISUAL selection.
    fn visual_end(&self) -> usize {
        let anchor = self.visual.as_ref().map_or(self.cursor, |v| v.anchor);
        anchor.max(self.cursor)
    }

    /// What a command yanks from the VISUAL selection.
    fn visual_text(&self) -> Option<String> {
        let v = self.visual.as_ref()?;
        if v.kind != VisualKind::Line {
            return self.selected_text();
        }
        let first = self.buf.line_of(v.anchor.min(self.cursor));
        Some(self.whole_lines(first, self.buf.line_of(self.visual_end())))
    }

    /// The selected bytes, in document order; a block gives a range per row,
    /// empty rows included.
    pub(crate) fn visual_ranges(&self) -> Vec<Range<usize>> {
        let Some(v) = &self.visual else {
            return Vec::new();
        };
        let first = v.anchor.min(self.cursor);
        let last = v.anchor.max(self.cursor);
        match v.kind {
            VisualKind::Char => vec![first..self.buf.next_boundary(last)],
            VisualKind::Line => {
                let end = self.buf.line_start(self.buf.line_of(last) + 1);
                vec![self.buf.start_of_line(first)..end]
            }
            VisualKind::Block => {
                let cols = self.block_columns(v);
                (self.buf.line_of(first)..=self.buf.line_of(last))
                    .map(|line| self.block_range(line, cols.start, cols.end))
                    .collect()
            }
        }
    }

    /// Calls `f` with the selected bytes that can show in `lines`: the
    /// native selection, or the VISUAL one, where a block gives a range for
    /// each of its lines in `lines` only. Allocates nothing, so a paint
    /// costs the lines in view however many lines are selected. Returns the
    /// ranges computed. Copying and editing use [`Document::selection_ranges`],
    /// the whole selection.
    pub(crate) fn visit_selection(
        &self,
        lines: Range<usize>,
        mut f: impl FnMut(Range<usize>),
    ) -> usize {
        let Some(v) = &self.visual else {
            return match self.sel {
                Some(a) if a != self.cursor => {
                    f(a.min(self.cursor)..a.max(self.cursor));
                    1
                }
                _ => 0,
            };
        };
        let first = v.anchor.min(self.cursor);
        let last = v.anchor.max(self.cursor);
        match v.kind {
            VisualKind::Char => f(first..self.buf.next_boundary(last)),
            VisualKind::Line => {
                let end = self.buf.line_start(self.buf.line_of(last) + 1);
                f(self.buf.start_of_line(first)..end);
            }
            VisualKind::Block => {
                let cols = self.block_columns(v);
                let from = self.buf.line_of(first).max(lines.start);
                let to = (self.buf.line_of(last) + 1).min(lines.end);
                for line in from..to {
                    f(self.block_range(line, cols.start, cols.end));
                }
                return to.saturating_sub(from);
            }
        }
        1
    }

    fn visual_command(&mut self, key: &str) -> bool {
        if self.visual.is_none()
            || !matches!(key, "d" | "x" | "y" | "c" | "s" | "u" | "U" | "gq" | "J")
        {
            return false;
        }
        let Some(v) = self.visual.clone() else {
            return false;
        };
        if key == "J" {
            let first = self.buf.line_of(v.anchor.min(self.cursor));
            let last = self.buf.line_of(self.visual_end());
            self.clear_visual();
            // one line joins the next, as `J` alone does
            self.join_lines(first, last.max(first + 1).min(self.last_line()));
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
        let left = self.block_columns(&v).start;
        let block_change = v.kind == VisualKind::Block && key == "c";
        let last = self.buf.line_of(self.visual_end());
        let text = self.visual_text();
        if let Some(t) = text {
            self.set_yank(t, v.kind == VisualKind::Line);
        }
        let mut ranges = self.visual_ranges();
        // a block change skips rows that end before the block starts
        let reached: Vec<Range<usize>> = ranges
            .iter()
            .filter(|r| !block_change || !r.is_empty() || self.display_col(r.start) == left)
            .cloned()
            .collect();
        let start = reached.first().unwrap_or(&ranges[0]).start;
        self.clear_visual();
        // like Vim, the cursor goes to the start of the selection
        self.cursor = if v.kind == VisualKind::Block {
            start
        } else {
            v.anchor.min(self.cursor)
        };
        if key == "y" {
            return true;
        }
        let targets: Vec<(usize, usize)> = if block_change {
            reached
                .iter()
                .skip(1)
                .map(|r| {
                    let line = self.buf.line_of(r.start);
                    (line, r.start - self.buf.line_start(line))
                })
                .collect()
        } else {
            Vec::new()
        };
        if v.kind == VisualKind::Line {
            let first = self.buf.line_of(ranges[0].start);
            ranges[0] = self.line_edit_range(first, last, key.chars().next().unwrap_or('d'));
        }
        let own = key != "c";
        if own {
            self.buf.open_step(self.cursor);
        } else {
            self.enter_insert();
        }
        for r in ranges.iter().rev() {
            self.splice(r.clone(), "");
        }
        self.cursor = if v.kind == VisualKind::Line && own {
            self.first_nonblank(self.buf.line_of(ranges[0].start))
        } else if v.kind == VisualKind::Line {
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
        if own {
            self.buf.close_step(self.cursor);
        }
        true
    }

    fn visual_case(&mut self, upper: bool) {
        let ranges = self.visual_ranges();
        let first = ranges.first().map_or(self.cursor, |r| r.start);
        self.clear_visual();
        self.cursor = first;
        self.change(|d| {
            for r in ranges.into_iter().rev() {
                let old = d.buf.slice(r.clone()).into_owned();
                let new = if upper {
                    old.to_uppercase()
                } else {
                    old.to_lowercase()
                };
                d.splice(r, &new);
            }
        });
    }

    fn visual_reflow(&mut self) {
        let Some(v) = self.visual.clone() else { return };
        // every visual mode formats whole rows, never block fragments
        let first = self.buf.line_of(v.anchor.min(self.cursor));
        let last = self.buf.line_of(v.anchor.max(self.cursor));
        let start = self.buf.line_start(first);
        let end = self.buf.line_start(last + 1);
        let nl = self.newline();
        let mut out = String::new();
        let mut row = first;
        while row <= last {
            let text = self
                .buf
                .slice(self.buf.line_start(row)..self.buf.line_end(row))
                .into_owned();
            let content = text.trim_start_matches(char::is_whitespace);
            if content.is_empty() {
                out.push_str(
                    &self
                        .buf
                        .slice(self.buf.line_start(row)..self.buf.line_start(row + 1)),
                );
                row += 1;
                continue;
            }
            let indent = text[..text.len() - content.len()].to_owned();
            let indent_cols = crate::grid::advance(&indent, 0);
            // a paragraph runs while the next row has the same indent
            let mut words: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
            let mut para_end = row;
            while para_end < last {
                let next = self
                    .buf
                    .slice(self.buf.line_start(para_end + 1)..self.buf.line_end(para_end + 1))
                    .into_owned();
                let c = next.trim_start_matches(char::is_whitespace);
                if c.is_empty() || next[..next.len() - c.len()] != indent {
                    break;
                }
                words.extend(next.split_whitespace().map(str::to_owned));
                para_end += 1;
            }
            let mut col = indent_cols;
            let mut has_word = false;
            out.push_str(&indent);
            for word in &words {
                let w = word.chars().count();
                if has_word && col + 1 + w > REFLOW {
                    out.push_str(nl);
                    out.push_str(&indent);
                    col = indent_cols;
                    has_word = false;
                }
                if has_word {
                    out.push(' ');
                    col += 1;
                }
                out.push_str(word);
                col += w;
                has_word = true;
            }
            // keep the paragraph's final separator, an unterminated end included
            out.push_str(
                &self
                    .buf
                    .slice(self.buf.line_end(para_end)..self.buf.line_start(para_end + 1)),
            );
            row = para_end + 1;
        }
        self.clear_visual();
        self.cursor = start;
        self.change(|d| {
            d.splice(start..end, &out);
        });
    }
}
