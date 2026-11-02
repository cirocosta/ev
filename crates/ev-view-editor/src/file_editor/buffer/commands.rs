//! a small vim grammar: [count] [operator [count]] motion.
use super::{Buffer, Edit, Patch, VisualMode, graphemes};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy)]
enum Extent {
    Exclusive,
    Inclusive,
    Line,
}

#[derive(Clone, Copy)]
struct Motion {
    to: usize,
    extent: Extent,
}

// keep counts bounded even when a key repeats for a long time.
const MAX_COUNT: usize = 1_000_000;

fn count_prefix(input: &str) -> (Option<usize>, &str) {
    if !input.starts_with(|c: char| matches!(c, '1'..='9')) {
        return (None, input);
    }
    let digits = input.bytes().take_while(u8::is_ascii_digit).count();
    let count = input[..digits].bytes().fold(0_usize, |n, digit| {
        (n.saturating_mul(10) + usize::from(digit - b'0')).min(MAX_COUNT)
    });
    (Some(count), &input[digits..])
}

impl Buffer {
    pub fn take_yank(&mut self) -> Option<String> {
        self.yanked.take()
    }

    pub(super) fn dispatch(&mut self, key: &str) {
        if let Some(prefix) = self.pending.strip_suffix('r') {
            let (count, _) = count_prefix(prefix);
            self.pending.clear();
            self.replace_char(key, count.unwrap_or(1));
            return;
        }
        let mut input = std::mem::take(&mut self.pending);
        input.push_str(key);
        let (count, rest) = count_prefix(&input);
        if rest.is_empty() || matches!(rest, "g" | "r") {
            self.pending = input;
        } else if self.visual_command(rest) {
            // visual operations retain their specialized block-change transaction.
        } else if let Some(op) = rest.chars().next().filter(|c| "dcy".contains(*c))
            && !rest.starts_with("ctrl-")
        {
            self.operator_input(op, &rest[1..], count, &input);
        } else {
            self.normal(rest, count);
        }
    }

    fn operator_input(&mut self, op: char, rest: &str, count: Option<usize>, input: &str) {
        let (after, motion) = count_prefix(rest);
        if motion.is_empty() || motion == "g" {
            self.pending = input.into();
            return;
        }
        let n = count
            .unwrap_or(1)
            .saturating_mul(after.unwrap_or(1))
            .min(MAX_COUNT);
        let repeated = motion.len() == 1 && motion.starts_with(op);
        let result = if repeated {
            Some(Motion {
                to: self.row_start((self.row(self.cursor) + n - 1).min(self.rows() - 1)),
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
            return;
        }
        let n = count.unwrap_or(1);
        match key {
            "v" => self.toggle_visual(VisualMode::Character),
            "V" => self.toggle_visual(VisualMode::Line),
            "ctrl-v" => self.toggle_visual(VisualMode::Block),
            "enter" => self.clear_visual(),
            "i" | "a" | "I" | "A" => self.insert_at(key),
            "o" | "O" => self.open_line(key == "o"),
            "x" | "s" => {
                let to = self.column_offset(self.cursor, n);
                self.operate(
                    if key == "s" { 'c' } else { 'd' },
                    Motion {
                        to,
                        extent: Extent::Exclusive,
                    },
                );
            }
            "D" | "C" => {
                let motion = self.motion("$", count, None).unwrap();
                self.operate(if key == "C" { 'c' } else { 'd' }, motion);
            }
            "J" => {
                let first = self.row(self.cursor);
                let last = first.saturating_add(n.max(2) - 1).min(self.rows() - 1);
                self.join_lines(first, last);
            }
            "S" => self.operator_input('c', "c", count, ""),
            "u" => self.undo(false),
            "ctrl-r" => self.undo(true),
            ":" => self.pending = ":".into(),
            _ => {}
        }
    }

    fn insert_at(&mut self, key: &str) {
        self.cursor = match key {
            "a" => self.next().min(self.end()),
            "I" => self.first_nonblank(self.row(self.cursor)),
            "A" => self.end(),
            _ => self.cursor,
        };
        self.enter();
    }

    fn open_line(&mut self, below: bool) {
        self.enter();
        let at = if below { self.end() } else { self.start() };
        self.splice(at..at, self.newline);
        self.cursor = if below { at + self.newline.len() } else { at };
    }

    fn first_nonblank(&self, row: usize) -> usize {
        let start = self.row_start(row);
        let end = self.row_end(row);
        start
            + self.text[start..end]
                .find(|c: char| !c.is_whitespace())
                .unwrap_or(end - start)
    }

    fn motion(
        &mut self,
        key: &str,
        count: Option<usize>,
        operator: Option<char>,
    ) -> Option<Motion> {
        let n = count.unwrap_or(1);
        let row = self.row(self.cursor);
        let (to, extent) = match key {
            "h" => (self.backward_chars(n), Extent::Exclusive),
            "l" => (self.column_offset(self.cursor, n), Extent::Exclusive),
            "j" | "k" => return self.vertical_motion(key == "j", n, operator.is_some()),
            "0" => (self.start(), Extent::Exclusive),
            "^" => (self.first_nonblank(row), Extent::Exclusive),
            "$" => {
                let row = row.saturating_add(n - 1).min(self.rows() - 1);
                let end = self.row_end(row);
                (
                    self.previous_at(end).max(self.row_start(row)),
                    Extent::Inclusive,
                )
            }
            "gg" | "G" => {
                let row = count.map_or(if key == "G" { self.rows() - 1 } else { 0 }, |n| {
                    (n - 1).min(self.rows() - 1)
                });
                (self.first_nonblank(row), Extent::Line)
            }
            "w" | "b" | "e" => return Some(self.word_motion(key, n, operator)),
            _ => return None,
        };
        Some(Motion { to, extent })
    }

    fn vertical_motion(&mut self, down: bool, n: usize, operator: bool) -> Option<Motion> {
        let row = self.row(self.cursor);
        let target = if down {
            row.saturating_add(n).min(self.rows() - 1)
        } else {
            row.saturating_sub(n)
        };
        // an operator at the edge must not delete the current line.
        if operator && target == row {
            return None;
        }
        let old = self.cursor;
        self.move_to_row(target);
        let to = std::mem::replace(&mut self.cursor, old);
        Some(Motion {
            to,
            extent: Extent::Line,
        })
    }

    fn backward_chars(&self, n: usize) -> usize {
        self.text[self.start()..self.cursor]
            .grapheme_indices(true)
            .rev()
            .nth(n - 1)
            .map_or(self.start(), |(i, _)| self.start() + i)
    }

    fn word_motion(&mut self, key: &str, n: usize, operator: Option<char>) -> Motion {
        let change_word = key == "w"
            && operator == Some('c')
            && self.text[self.cursor..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_whitespace());
        let inclusive = key == "e" || change_word;
        let origin = self.cursor;
        for i in 0..n {
            let old = self.cursor;
            if inclusive {
                self.word_end(change_word && i == 0);
            } else {
                self.word(key == "b");
            }
            if key == "w" && operator.is_some() && !inclusive && i + 1 == n {
                self.clip_word_operator(old);
            }
            if self.cursor == old && !(change_word && i == 0) {
                break;
            }
        }
        let to = std::mem::replace(&mut self.cursor, origin);
        Motion {
            to,
            extent: if inclusive {
                Extent::Inclusive
            } else {
                Extent::Exclusive
            },
        }
    }

    // the final word of an operator stops at EOL instead of joining lines.
    fn clip_word_operator(&mut self, old: usize) {
        if self.row(self.cursor) > self.row(old) && old < self.line_end(old) {
            self.cursor = self.line_end(old);
        }
    }

    fn word_end(&mut self, include_current: bool) {
        let start = self.start();
        self.cursor = self.text[start..]
            .split_word_bound_indices()
            .filter(|(_, s)| !s.trim().is_empty())
            .map(|(i, s)| self.previous_at(start + i + s.len()))
            .find(|&end| end > self.cursor || (include_current && end == self.cursor))
            .unwrap_or_else(|| self.cursor.max(self.previous_at(self.text.len())));
    }

    fn operate(&mut self, op: char, motion: Motion) {
        let mut range = self.cursor.min(motion.to)..self.cursor.max(motion.to);
        match motion.extent {
            Extent::Line => {
                range.start = self.line_start(range.start);
                range.end = self
                    .lines
                    .get(self.row(range.end) + 1)
                    .copied()
                    .unwrap_or(self.text.len());
            }
            Extent::Inclusive => range.end = self.next_at(range.end).min(self.line_end(range.end)),
            Extent::Exclusive => {}
        }
        self.yanked = (!range.is_empty()).then(|| self.text[range.clone()].to_owned());
        if op == 'y' {
            return;
        }
        if matches!(motion.extent, Extent::Line) {
            self.line_edit_range(&mut range, if op == 'c' { "c" } else { "d" });
        }
        if op == 'c' {
            self.enter();
            self.splice(range.clone(), "");
            self.cursor = range.start;
        } else {
            self.change(|b| {
                b.splice(range.clone(), "");
                b.cursor = range.start;
            });
        }
    }

    fn replace_char(&mut self, key: &str, n: usize) {
        if key.graphemes(true).count() != 1 || key.chars().any(char::is_control) {
            return;
        }
        let visual = self.visual_mode();
        let ranges = if visual.is_some() {
            self.visual_ranges()
        } else {
            let end = self.column_offset(self.cursor, n);
            if graphemes(&self.text[self.cursor..end]).count() != n {
                return;
            }
            std::iter::once(self.cursor..end).collect()
        };
        let columns = self
            .visual
            .as_ref()
            .filter(|v| v.mode == VisualMode::Block)
            .map(|v| self.block_columns(v));
        let first = ranges.first().map_or(self.cursor, |r| r.start);
        let padding = columns
            .as_ref()
            .filter(|_| self.text[first..].starts_with('\t'))
            .map_or(0, |c| c.start.saturating_sub(self.display_column(first)));
        let edits: Vec<_> = ranges
            .into_iter()
            .filter_map(|range| self.replacement_edit(range, key, columns.as_ref()))
            .collect();
        self.clear_visual();
        self.cursor = first;
        let after = if visual.is_none() {
            first + key.len() * (n - 1)
        } else {
            first + padding
        };
        if edits.is_empty() {
            self.cursor = after;
            return;
        }
        let patch = Patch { edits };
        self.change(|b| {
            let (range, replacement) = patch.replacement(&b.text, false);
            b.replace(range, &replacement);
            b.record(patch);
            b.cursor = after;
        });
    }
    fn replacement_edit(
        &self,
        range: Range<usize>,
        key: &str,
        columns: Option<&Range<usize>>,
    ) -> Option<Edit> {
        let removed = &self.text[range.clone()];
        let mut column = self.display_column(range.start);
        let mut inserted = String::new();
        for (_, g) in graphemes(removed) {
            let width = Self::column_width(g, column);
            if g.contains('\n') {
                inserted.push_str(g);
            } else {
                let selected = columns.map_or(column..column + 1, |c| {
                    column.max(c.start)..(column + width).min(c.end)
                });
                inserted.push_str(&" ".repeat(selected.start - column));
                inserted.push_str(&key.repeat(selected.len()));
                if columns.is_some() {
                    inserted.push_str(&" ".repeat(column + width - selected.end));
                }
            }
            column += width;
        }
        (inserted != removed).then(|| Edit {
            at: range.start,
            removed: removed.into(),
            inserted,
        })
    }
}
