//! Messages: the rows of one prompt or one answer, taken together.
//!
//! The model gives a message as consecutive text blocks of one role.
//! Three things need the whole message: cutting a long one, hovering it
//! for its copy control, and copying its source. They live here, with the
//! rest of what reads `RowBody`. Every function reads a bounded part of
//! the tree: a message is scanned at most [`SCAN`] rows each way.
//!
//! **Prompts.** A prompt longer than 9 lines shows its first 6 and says
//! "Show more (N lines)". A line is a line of the text the reader wrote;
//! the view collapses blank lines between paragraphs to one visual
//! line, while copying keeps their original count.
//!
//! **Answers.** An older answer taller than 240 px shows a preview. The
//! height is the surface's (measured once a row has been prepared, the
//! estimate before), so the cut is a function of heights ([`answer_cut`]),
//! and the preview ends with the row in which the 240th pixel falls: a
//! block is never drawn in part.

use std::fmt::Write as _;
use std::ops::Range;

use ev_live::row::model::{Align, BlockKind, Role, Span, SpanStyle, TextBlock};
use ev_live::{Row as LiveRow, RowBody, Tree};

use crate::feed::clip::{Clip, ClipKind};

/// The most rows scanned from a row to either end of its message.
pub const SCAN: usize = 20_000;
/// A prompt longer than this many lines is cut.
pub const PROMPT_LONG: u32 = 9;
/// A cut prompt shows this many lines.
pub const PROMPT_SHOWN: u32 = 6;
/// An older answer taller than this many pixels is cut.
pub const ANSWER_CAP: f32 = 240.0;

/// The kind of message a body belongs to, if it is a block of one.
pub fn role_of(body: &RowBody) -> Option<Role> {
    match body {
        RowBody::Text(block) if matches!(block.role, Role::User | Role::Answer) => Some(block.role),
        _ => None,
    }
}

/// The rows of the message that holds the row at `at`, and its role.
pub fn message_at(rows: &Tree<LiveRow>, at: usize) -> Option<(Range<usize>, Role)> {
    let first = rows.get(at)?;
    let role = role_of(&first.body)?;
    let same = |row: &LiveRow| role_of(&row.body) == Some(role) && row.depth == first.depth;
    let opens = |row: &LiveRow| matches!(&*row.body, RowBody::Text(block) if block.opens);
    let mut start = at;
    if !opens(first) {
        let limit = at.saturating_sub(SCAN);
        'back: while start > limit {
            let leaf = rows.leaf_prefix(start - 1)?;
            for previous in leaf.iter().rev().take(start - limit) {
                if !same(previous) {
                    break 'back;
                }
                start -= 1;
                if opens(previous) {
                    break 'back;
                }
            }
        }
    }
    let mut end = at + 1;
    if rows.get(end).is_some_and(|row| same(row) && !opens(row)) {
        end += 1;
        for row in rows.range(end..rows.len().min(at.saturating_add(SCAN))) {
            if !same(row) || opens(row) {
                break;
            }
            end += 1;
        }
    }
    Some((start..end, role))
}

/// The lines of a block's text.
pub fn lines_of(block: &TextBlock) -> u32 {
    let breaks = block.text.bytes().filter(|&b| b == b'\n').count();
    u32::try_from(breaks + 1).unwrap_or(u32::MAX)
}

/// The byte where the first `lines` lines of `text` end.
pub fn lines_end(text: &str, lines: u32) -> usize {
    let mut seen = 0;
    for (at, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            seen += 1;
            if seen == lines {
                return at;
            }
        }
    }
    text.len()
}

/// The clips of the prompt made of the rows in `range`: one for each row
/// when it is cut, `None` for each when it is not.
pub fn prompt_clips(rows: &Tree<LiveRow>, range: Range<usize>) -> Vec<(u64, Option<Clip>)> {
    // the text blocks of the prompt, read from the tree each time they are
    // needed: no list of them is kept
    let blocks = |range: Range<usize>| {
        rows.range(range).filter_map(|row| match &*row.body {
            RowBody::Text(block) => Some((row.id.0, block)),
            _ => None,
        })
    };
    let (mut count, mut total, mut first) = (0usize, 0u32, None);
    let mut cut = (0usize, 0u32);
    for (id, block) in blocks(range.clone()) {
        // only a real paragraph break contributes a blank line
        total = total.saturating_add(u32::from(count > 0 && block.blank_lines_before > 0));
        if total < PROMPT_SHOWN {
            cut = (count, PROMPT_SHOWN - total);
        }
        first.get_or_insert(id);
        count += 1;
        total = total.saturating_add(lines_of(block));
    }
    let Some(head) = first else {
        return Vec::new();
    };
    if total <= PROMPT_LONG {
        return blocks(range).map(|(id, _)| (id, None)).collect();
    }
    let last = count - 1;
    blocks(range)
        .enumerate()
        .map(|(index, (id, _))| {
            let kind = match index.cmp(&cut.0) {
                std::cmp::Ordering::Less => return (id, None),
                std::cmp::Ordering::Equal => ClipKind::Cut {
                    lines: cut.1,
                    hidden: total - PROMPT_SHOWN,
                },
                std::cmp::Ordering::Greater => ClipKind::Tail,
            };
            let clip = Clip {
                kind,
                head,
                last: index == last,
                open_by_default: false,
            };
            (id, Some(clip))
        })
        .collect()
}

/// What a row of an answer is to a table.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Table {
    /// Not a row of a table.
    No,
    /// A table's header row.
    Header,
    /// A row of a table's body.
    Body,
}

impl Table {
    /// What the row's body is to a table.
    pub fn of(body: &RowBody) -> Self {
        match body {
            RowBody::Text(block) => match block.kind {
                BlockKind::TableRow { header: true, .. } => Self::Header,
                BlockKind::TableRow { .. } => Self::Body,
                _ => Self::No,
            },
            _ => Self::No,
        }
    }
}

/// How far a cut is from the cap, for choosing between two.
fn off(sum: f32) -> f32 {
    (sum - ANSWER_CAP).abs()
}

/// The closer to the cap of the cut before a table (its index and the
/// height up to it) and the one after it.
fn closer(before: Option<(usize, f32)>, after: (usize, f32)) -> usize {
    match before {
        Some((index, sum)) if off(sum) <= off(after.1) => index,
        _ => after.0,
    }
}

/// Where the preview of an answer made of `rows`, their heights and what
/// each is to a table, ends: the index of the row in which the cap falls,
/// when rows follow it. `None` when the answer is not taller than the
/// cap, or the cap falls in its last row, which leaves nothing to hide.
/// A cut never leaves a table with its header and fewer than two body
/// rows above it: it moves to before the table or to after two body rows
/// (after the table when it has fewer), whichever is closer to the cap.
pub fn answer_cut(rows: impl Iterator<Item = (f32, Table)>) -> Option<usize> {
    /// Where the scan is.
    enum Stage {
        Scanning,
        /// The cap fell in the row: a row that follows confirms it.
        Cap(usize),
        /// The cap fell in a table with fewer than two body rows above:
        /// the cut before the table, if there is one.
        Waiting(Option<(usize, f32)>),
        /// Two body rows are in: a row that follows confirms the cut
        /// after them.
        Decide(Option<(usize, f32)>, (usize, f32)),
    }
    let mut sum = 0.0_f32;
    // the header of the table the scan is in, and the height before it
    let mut table: Option<(usize, f32)> = None;
    let mut bodies = 0usize;
    let mut stage = Stage::Scanning;
    for (index, (height, kind)) in rows.enumerate() {
        match stage {
            Stage::Cap(at) => return Some(at),
            Stage::Decide(before, after) => return Some(closer(before, after)),
            Stage::Waiting(before) if kind != Table::Body => {
                // the table ended: the cut after it, the row before this one
                return Some(closer(before, (index - 1, sum)));
            }
            _ => {}
        }
        match kind {
            Table::Header => {
                table = Some((index, sum));
                bodies = 0;
            }
            Table::Body => bodies += 1,
            Table::No => table = None,
        }
        sum += height;
        match stage {
            Stage::Scanning if sum >= ANSWER_CAP => {
                let early = match kind {
                    Table::Header => true,
                    Table::Body => bodies < 2,
                    Table::No => false,
                };
                stage = if early {
                    let before =
                        table.and_then(|(head, up_to)| Some((head.checked_sub(1)?, up_to)));
                    Stage::Waiting(before)
                } else {
                    Stage::Cap(index)
                };
            }
            Stage::Waiting(before) if bodies >= 2 => stage = Stage::Decide(before, (index, sum)),
            _ => {}
        }
    }
    match stage {
        // nothing follows the row the cap fell in
        Stage::Scanning | Stage::Cap(_) => None,
        // the table runs to the end: only the cut before it leaves rows
        Stage::Waiting(before) | Stage::Decide(before, _) => before.map(|(index, _)| index),
    }
}

/// The clips of the answer made of the `len` rows `ids`, the first of
/// which is `head`, cut after row `cut`. It is an iterator so that a
/// judged answer needs no list of its own.
pub fn answer_clips(
    head: u64,
    ids: impl Iterator<Item = u64>,
    len: usize,
    cut: Option<usize>,
    open_by_default: bool,
) -> impl Iterator<Item = (u64, Option<Clip>)> {
    let last = len.saturating_sub(1);
    ids.enumerate().map(move |(index, id)| {
        let kind = match cut {
            Some(c) if index == c => ClipKind::Cut {
                lines: u32::MAX,
                hidden: 0,
            },
            Some(c) if index > c => ClipKind::Tail,
            _ => return (id, None),
        };
        let clip = Clip {
            kind,
            head,
            last: index == last,
            open_by_default,
        };
        (id, Some(clip))
    })
}

/// What copying the message of `range` puts on the clipboard: a prompt with its
/// original blank-line counts (blank lines and CRLF normalized, surrounding
/// whitespace trimmed), an answer as Markdown
/// rebuilt from its blocks (the model keeps blocks, not the source).
pub fn source(rows: &Tree<LiveRow>, range: Range<usize>, role: Role) -> String {
    let blocks: Vec<&TextBlock> = rows
        .range(range)
        .filter_map(|row| match &*row.body {
            RowBody::Text(block) => Some(block),
            _ => None,
        })
        .collect();
    if role == Role::User {
        return prompt_source(&blocks);
    }
    let mut out = String::new();
    let mut fence = String::new();
    // where the content of the open list items starts, outermost first
    let mut columns: Vec<usize> = Vec::new();
    for (at, block) in blocks.iter().enumerate() {
        if at > 0 {
            separate(blocks[at - 1], block, &mut out);
        }
        if let BlockKind::Code { first_line, .. } = block.kind
            && first_line <= 1
        {
            fence = fence_of(&blocks[at..]);
        }
        let from = out.len();
        markdown(block, &fence, &mut out);
        match &block.kind {
            // a table's separator row follows its header
            BlockKind::TableRow {
                header: true,
                aligns,
                ..
            } => {
                out.push_str("\n|");
                for column in 0..aligns.len().max(1) {
                    out.push_str(match aligns.get(column) {
                        Some(Align::Left) => " :--- |",
                        Some(Align::Center) => " :---: |",
                        Some(Align::Right) => " ---: |",
                        Some(Align::None) | None => " --- |",
                    });
                }
            }
            // a code block ends where no later chunk of it follows
            BlockKind::Code { .. }
                if !blocks.get(at + 1).is_some_and(|next| continues_code(next)) =>
            {
                out.push('\n');
                out.push_str(&fence);
            }
            _ => {}
        }
        let column = column_of(block, &mut columns);
        if column > 0 {
            indent(&mut out, from, column);
        }
    }
    out.trim().to_owned()
}

/// Reassemble plain text with one reserved buffer, including large separators.
fn prompt_source(blocks: &[&TextBlock]) -> String {
    let capacity = blocks
        .iter()
        .enumerate()
        .map(|(at, block)| {
            block.text.len()
                + if at > 0 {
                    block.blank_lines_before as usize + 1
                } else {
                    0
                }
        })
        .sum();
    let mut out = String::with_capacity(capacity);
    for (at, block) in blocks.iter().enumerate() {
        if at > 0 {
            out.extend(std::iter::repeat_n(
                '\n',
                block.blank_lines_before as usize + 1,
            ));
        }
        out.push_str(&block.text);
    }
    // Keep the whole-message trim semantics, including Unicode whitespace
    // in a separate row. Trim in place instead of cloning the large buffer.
    let start = out.len() - out.trim_start().len();
    let end = out.trim_end().len();
    if start >= end {
        out.clear();
    } else {
        out.truncate(end);
        if start > 0 {
            out.drain(..start);
        }
    }
    out
}

/// The column a block starts at: that of the content of the list item it
/// is in. `columns` holds those of the open items and is brought up to date.
/// A quote or a table does not say which item it is in: it is written at
/// the margin, which ends the list, so what follows starts there again.
fn column_of(block: &TextBlock, columns: &mut Vec<usize>) -> usize {
    let BlockKind::ListItem { ordered, level, .. } = block.kind else {
        columns.truncate(usize::from(block.indent));
        return columns.last().copied().unwrap_or(0);
    };
    columns.truncate(usize::from(level));
    let column = columns.last().copied().unwrap_or(0);
    let marker = ordered.map_or(2, |n| n.to_string().len() + 2);
    columns.push(column + marker);
    column
}

/// Moves the lines of `out` after the byte `from` right by `column`.
fn indent(out: &mut String, from: usize, column: usize) {
    let text = out.split_off(from);
    for (at, line) in text.split('\n').enumerate() {
        if at > 0 {
            out.push('\n');
        }
        if !line.is_empty() {
            out.extend(std::iter::repeat_n(' ', column));
        }
        out.push_str(line);
    }
}

/// True for a later chunk of a code block that several rows show.
fn continues_code(block: &TextBlock) -> bool {
    matches!(block.kind, BlockKind::Code { first_line, .. } if first_line > 1)
}

/// The fence of the code block `blocks` starts with: longer than any run
/// of backticks that starts one of its lines.
fn fence_of(blocks: &[&TextBlock]) -> String {
    let later = blocks[1..].iter().take_while(|b| continues_code(b));
    let longest = blocks[..1]
        .iter()
        .chain(later)
        .flat_map(|block| block.text.lines())
        .map(|line| line.trim_start().bytes().take_while(|&b| b == b'`').count())
        .max()
        .unwrap_or(0);
    "`".repeat((longest + 1).max(3))
}

/// Writes what stands between two blocks of an answer: a line break
/// between list items and inside a table or a code block, a blank line
/// otherwise. The blank line between two paragraphs of a quote is one of
/// the quote.
fn separate(prev: &TextBlock, next: &TextBlock, out: &mut String) {
    use BlockKind::{Code, ListItem, Quote, TableRow};
    match (&prev.kind, &next.kind) {
        (ListItem { .. }, ListItem { .. }) | (TableRow { .. }, TableRow { header: false, .. }) => {
            out.push('\n');
        }
        (Code { .. }, _) if continues_code(next) => out.push('\n'),
        (Quote { level: a }, Quote { level: b }) => {
            out.push('\n');
            out.push_str(quote_marks(*a.min(b)).trim_end());
            out.push('\n');
        }
        _ => out.push_str("\n\n"),
    }
}

/// What the lines of a quote start with.
fn quote_marks(level: u8) -> String {
    "> ".repeat(usize::from(level.max(1)))
}

/// One block as Markdown, a code block between lines of `fence`.
fn markdown(block: &TextBlock, fence: &str, out: &mut String) {
    match &block.kind {
        BlockKind::Paragraph => inline(block, 0..block.text.len(), out),
        BlockKind::Heading(level) => {
            for _ in 0..(*level).max(1) {
                out.push('#');
            }
            out.push(' ');
            inline(block, 0..block.text.len(), out);
        }
        BlockKind::Code { lang, first_line } => {
            if *first_line <= 1 {
                out.push_str(fence);
                out.push_str(lang);
                out.push('\n');
            }
            out.push_str(&block.text);
        }
        BlockKind::ListItem { ordered, task, .. } => {
            match ordered {
                Some(n) => {
                    let _ = write!(out, "{n}. ");
                }
                None => out.push_str("- "),
            }
            match task {
                Some(true) => out.push_str("[x] "),
                Some(false) => out.push_str("[ ] "),
                None => {}
            }
            inline(block, 0..block.text.len(), out);
        }
        BlockKind::Quote { level } => {
            let marks = quote_marks(*level);
            let mut text = String::new();
            inline(block, 0..block.text.len(), &mut text);
            for (at, line) in text.split('\n').enumerate() {
                if at > 0 {
                    out.push('\n');
                }
                out.push_str(&marks);
                out.push_str(line);
            }
        }
        BlockKind::TableRow { cells, .. } => {
            out.push('|');
            for cell in cells.iter() {
                out.push(' ');
                let start = (cell.start as usize).min(block.text.len());
                let end = (cell.end as usize).min(block.text.len());
                let mut text = String::new();
                inline(block, start..end, &mut text);
                // a bar ends the cell, in code too
                out.push_str(&text.replace('|', "\\|"));
                out.push_str(" |");
            }
        }
        BlockKind::Rule => out.push_str("---"),
        BlockKind::Image { url } => {
            out.push_str("![");
            out.push_str(&block.text);
            out.push_str("](");
            destination(url, out);
            out.push(')');
        }
        BlockKind::Diagram { lang } => {
            out.push_str("```");
            out.push_str(lang);
            out.push('\n');
            out.push_str(block.text.trim_end_matches('\n'));
            out.push_str("\n```");
        }
    }
}

/// A mark around a run of text, and what it is written with.
#[derive(Copy, Clone, PartialEq)]
enum Mark<'a> {
    Bold,
    Italic,
    Strike,
    Link(&'a str),
}

impl Mark<'_> {
    fn open(self, out: &mut String) {
        match self {
            Self::Link(_) => out.push('['),
            _ => self.close(out),
        }
    }

    fn close(self, out: &mut String) {
        match self {
            Self::Bold => out.push_str("**"),
            Self::Italic => out.push('*'),
            Self::Strike => out.push_str("~~"),
            Self::Link(url) => {
                out.push_str("](");
                destination(url, out);
                out.push(')');
            }
        }
    }
}

/// The marks of a span. Code is not one: it goes around the text itself,
/// inside all of them, as nothing in it is a mark.
fn marks_of(span: &Span) -> impl Iterator<Item = Mark<'_>> {
    let has = |bit, mark| span.style.has(bit).then_some(mark);
    let link = span.link.as_deref().map(Mark::Link);
    [
        link.filter(|_| span.style.has(SpanStyle::LINK)),
        has(SpanStyle::BOLD, Mark::Bold),
        has(SpanStyle::ITALIC, Mark::Italic),
        has(SpanStyle::STRIKE, Mark::Strike),
    ]
    .into_iter()
    .flatten()
}

/// The bytes `range` of a block's text with its spans as Markdown marks.
fn inline(block: &TextBlock, range: Range<usize>, out: &mut String) {
    // the styled runs: text of two styles is two spans side by side, and a
    // mark that both have stays open between them
    let mut runs: Vec<(Range<usize>, &Span)> = Vec::new();
    let mut at = range.start;
    for span in block.spans.iter() {
        let start = (span.range.start as usize).max(at);
        let end = (span.range.end as usize).min(range.end);
        if start < end && block.text.is_char_boundary(start) && block.text.is_char_boundary(end) {
            runs.push((start..end, span));
            at = end;
        }
    }
    let mut open: Vec<Mark> = Vec::new();
    let mut at = range.start;
    for (index, (run, span)) in runs.iter().enumerate() {
        // what ends here closes, and what was opened inside it
        let keep = open
            .iter()
            .take_while(|&&mark| run.start == at && marks_of(span).any(|m| m == mark))
            .count();
        for mark in open.drain(keep..).rev() {
            mark.close(out);
        }
        text(&block.text[at..run.start], out);
        // the mark that lasts longest opens first: it is around the others
        let mut new: Vec<(usize, Mark)> = marks_of(span)
            .filter(|mark| !open.contains(mark))
            .map(|mark| {
                let mut end = run.start;
                let lasting = runs[index..].iter().take_while(|(next, span)| {
                    let goes_on = next.start == end && marks_of(span).any(|m| m == mark);
                    end = next.end;
                    goes_on
                });
                (lasting.count(), mark)
            })
            .collect();
        new.sort_by_key(|&(lasting, _)| std::cmp::Reverse(lasting));
        for (_, mark) in new {
            mark.open(out);
            open.push(mark);
        }
        if span.style.has(SpanStyle::CODE) {
            code(&block.text[run.clone()], out);
        } else {
            text(&block.text[run.clone()], out);
        }
        at = run.end;
    }
    for mark in open.into_iter().rev() {
        mark.close(out);
    }
    text(&block.text[at..range.end.max(at)], out);
}

/// Words as they are; a line break of the text is a hard one, which two
/// spaces make.
fn text(words: &str, out: &mut String) {
    for (at, line) in words.split('\n').enumerate() {
        if at > 0 {
            out.push_str("  \n");
        }
        out.push_str(line);
    }
}

/// A code span: between more backticks than any run of them inside, and a
/// space from one at an edge.
fn code(source: &str, out: &mut String) {
    let longest = source
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    let ticks = "`".repeat(longest + 1);
    let spaced = source.starts_with(' ') && source.ends_with(' ') && !source.trim().is_empty();
    let pad = if spaced || source.starts_with('`') || source.ends_with('`') {
        " "
    } else {
        ""
    };
    let _ = write!(out, "{ticks}{pad}{source}{pad}{ticks}");
}

/// Where a link goes, between angle brackets when something in it would end
/// it or read as an escape. Those are escaped inside the brackets, and an
/// ampersand that would read as an entity is written as one anywhere.
fn destination(url: &str, out: &mut String) {
    let mut depth = 0i32;
    let balanced = url.bytes().all(|b| {
        depth += i32::from(b == b'(') - i32::from(b == b')');
        depth >= 0
    }) && depth == 0;
    // a backslash before anything else is one
    let escapes = (url.split('\\').skip(1))
        .any(|after| after.is_empty() || after.starts_with(|c: char| c.is_ascii_punctuation()));
    let bare = balanced && !escapes && !url.contains(' ') && !url.starts_with('<');
    if !bare {
        out.push('<');
    }
    for (at, c) in url.char_indices() {
        match c {
            '&' if ends_an_entity(&url[at + 1..]) => out.push_str("&amp;"),
            '<' | '>' | '\\' if !bare => out.extend(['\\', c]),
            _ => out.push(c),
        }
    }
    if !bare {
        out.push('>');
    }
}

/// Whether what follows an ampersand makes it an entity, like `amp;` or
/// `#38;`. A name that is none counts too: escaping it changes nothing.
fn ends_an_entity(after: &str) -> bool {
    let name = after.strip_prefix('#').unwrap_or(after);
    let rest = name.trim_start_matches(|c: char| c.is_ascii_alphanumeric());
    rest.len() < name.len() && rest.starts_with(';')
}

#[cfg(test)]
mod tests {
    use super::Table::{Body, Header, No};
    use super::*;

    // Kept as the pre-optimization reference for boundary comparisons and timing.
    fn original(rows: &Tree<LiveRow>, at: usize) -> Option<(Range<usize>, Role)> {
        let first = rows.get(at)?;
        let role = role_of(&first.body)?;
        let same = |index: usize| {
            rows.get(index)
                .is_some_and(|r| role_of(&r.body) == Some(role) && r.depth == first.depth)
        };
        let opens = |index: usize| {
            rows.get(index)
                .is_some_and(|r| matches!(&*r.body, RowBody::Text(block) if block.opens))
        };
        let mut start = at;
        while start > 0 && at - start < SCAN && !opens(start) && same(start - 1) {
            start -= 1;
        }
        let mut end = at + 1;
        while end < rows.len() && end - at < SCAN && same(end) && !opens(end) {
            end += 1;
        }
        Some((start..end, role))
    }

    fn fixture() -> (Tree<LiveRow>, Vec<(usize, usize)>) {
        let mut specs = vec![(Role::Answer, 0, true); 3_000];
        // Surround each run with different roles, depths and opening markers.
        let mut runs = Vec::new();
        for (n, role, depth) in [
            (1, Role::User, 0),
            (8, Role::Answer, 0),
            (80, Role::User, 1),
            (1000, Role::Answer, 1),
            (20_000, Role::User, 0),
            (40_005, Role::Answer, 0),
            (3, Role::Answer, 0),
        ] {
            let start = specs.len();
            specs.extend((0..n).map(|i| (role, depth, i == 0)));
            runs.push((start, n));
        }
        let user = ev_live::row::internals::parse("text", Role::User)
            .blocks
            .remove(0);
        let answer = ev_live::row::internals::parse("text", Role::Answer)
            .blocks
            .remove(0);
        let rows = specs
            .into_iter()
            .enumerate()
            .map(|(id, (role, depth, opens))| {
                let mut block = if role == Role::User {
                    user.clone()
                } else {
                    answer.clone()
                };
                block.opens = opens;
                LiveRow {
                    id: ev_live::RowId(id as u64),
                    rev: 0,
                    depth,
                    fold: ev_live::row::model::Fold::None,
                    body: std::sync::Arc::new(RowBody::Text(block)),
                }
            })
            .collect();
        (rows, runs)
    }

    #[test]
    fn message_at_matches_original_boundaries() {
        let (rows, runs) = fixture();
        assert_eq!(message_at(&Tree::default(), 0), None);
        for (start, n) in runs {
            for offset in [0, 1, n / 2, n.saturating_sub(1), 19_999, 20_000, 20_001] {
                if offset < n {
                    let at = start + offset;
                    assert_eq!(message_at(&rows, at), original(&rows, at), "at {at}");
                }
            }
        }
        for at in [0, 2_999, 3_000] {
            assert_eq!(message_at(&rows, at), original(&rows, at));
        }
        assert_eq!(message_at(&rows, rows.len()), original(&rows, rows.len()));
        assert_eq!(message_at(&rows, usize::MAX), original(&rows, usize::MAX));
    }

    #[test]
    #[ignore = "manual release timing"]
    fn message_at_timing() {
        use std::hint::black_box;
        use std::time::Instant;
        let (rows, runs) = fixture();
        for (start, n) in runs.into_iter().take(5) {
            for (label, at) in [
                ("head", start),
                ("mid", start + n / 2),
                ("tail", start + n - 1),
            ] {
                let iterations = (200_000 / n).clamp(20, 20_000);
                let mut times = [Vec::new(), Vec::new()];
                for trial in 0..11 {
                    for k in 0..2 {
                        let which = (trial + k) % 2;
                        let f = if which == 0 { original } else { message_at };
                        let before = Instant::now();
                        for _ in 0..iterations {
                            black_box(f(black_box(&rows), black_box(at)));
                        }
                        let elapsed = before.elapsed().as_nanos() as f64 / iterations as f64;
                        if trial > 0 {
                            times[which].push(elapsed);
                        }
                    }
                }
                for values in &mut times {
                    values.sort_by(f64::total_cmp);
                }
                println!(
                    "n={n} {label} iterations={iterations} old p50={:.1} p95={:.1} ns new p50={:.1} p95={:.1} ns",
                    times[0][5], times[0][9], times[1][5], times[1][9]
                );
            }
        }
    }

    #[test]
    fn message_ranges_stop_at_role_depth_and_opening_changes() {
        let rows: Tree<LiveRow> = [
            (Role::User, 0, true),
            (Role::Answer, 0, true),
            (Role::Answer, 0, false),
            (Role::Answer, 0, false),
            (Role::Answer, 0, true),
            (Role::Answer, 1, false),
            (Role::Answer, 1, false),
            (Role::Thinking, 1, false),
        ]
        .into_iter()
        .enumerate()
        .map(|(id, (role, depth, opens))| {
            let mut block = ev_live::row::internals::parse("text", role)
                .blocks
                .remove(0);
            block.opens = opens;
            LiveRow {
                id: ev_live::RowId(id as u64),
                rev: 0,
                depth,
                fold: ev_live::row::model::Fold::None,
                body: std::sync::Arc::new(RowBody::Text(block)),
            }
        })
        .collect();
        for at in 0..=rows.len() {
            assert_eq!(message_at(&rows, at), original(&rows, at));
        }
        assert_eq!(message_at(&rows, 0), Some((0..1, Role::User)));
        for at in 1..4 {
            assert_eq!(message_at(&rows, at), Some((1..4, Role::Answer)));
        }
        assert_eq!(message_at(&rows, 4), Some((4..5, Role::Answer)));
        assert_eq!(message_at(&rows, 6), Some((5..7, Role::Answer)));
        assert_eq!(message_at(&rows, rows.len()), None);
    }

    /// The blocks of an answer, and what copying it gives.
    fn copied(answer: &str) -> (Vec<TextBlock>, String) {
        let blocks = ev_live::row::internals::parse(answer, Role::Answer).blocks;
        let rows: Tree<LiveRow> = (0..)
            .zip(&blocks)
            .map(|(id, block)| LiveRow {
                id: ev_live::RowId(id),
                rev: 0,
                depth: 0,
                fold: ev_live::row::model::Fold::None,
                body: std::sync::Arc::new(RowBody::Text(block.clone())),
            })
            .collect();
        let copy = source(&rows, 0..rows.len(), Role::Answer);
        (blocks, copy)
    }

    #[test]
    fn an_answer_copies_as_it_was_written() {
        for answer in [
            // styles side by side, and inside one another
            "**Fix `foo` now**",
            "**`x.rs`**: see [the **user** guide](u) and **[a](u) b**",
            "*it **both** it* and ***both** it* and ~~a **b**~~",
            // what a character would end
            "``a`b`` and `` ` ``",
            "[a](<b c.md>) and [b](e_(f)) and [c](<g)>)",
            "| a | b |\n| --- | --- |\n| `x \\| y` | p \\| q |",
            // where a paragraph ends, and where only a line does
            "- a\n\n  second\n\n- b",
            "10. a\n\n    second  \n    line",
            "> one\n>\n> two  \n> lines\n>\n> > inner",
            "one  \ntwo",
            "| a |\n| --- |\n| b |\n\n| c |\n| --- |\n| d |",
        ] {
            assert_eq!(copied(answer).1, answer);
        }
    }

    /// Where a copied link goes is where the link went, whatever is in it.
    #[test]
    fn a_copied_link_goes_where_it_went() {
        for (link, copy) in [
            // between angle brackets, a bracket or a backslash is escaped
            (r"<a b\>c>", r"<a b\>c>"),
            (r"<a \<b>", r"<a \<b>"),
            (r"<a b\\>", r"<a b\\>"),
            (r"<C:\my files\x>", r"<C:\\my files\\x>"),
            // these would mean something else without them
            (r"\<a", r"<\<a>"),
            (r"a\\_b", r"<a\\_b>"),
            (r"a\\", r"<a\\>"),
            // and these do not
            (r"C:\files\x", r"C:\files\x"),
            ("a<b>", "a<b>"),
            // what would read as an entity is one of its ampersand
            ("a&amp;amp;b", "a&amp;amp;b"),
            ("a&amp;#38;b&amp;#x26;c", "a&amp;#38;b&amp;#x26;c"),
            (r"a\&amp;b", "a&amp;amp;b"),
            (r"a\\&amp;lt;b", r"<a\\&amp;lt;b>"),
            ("<a b&amp;copy;>", "<a b&amp;copy;>"),
            // and any other ampersand is itself
            ("a?b=1&c=2;d&e", "a?b=1&c=2;d&e"),
            ("a&amp;b&;&#;", "a&b&;&#;"),
        ] {
            for mark in ["", "!"] {
                let answer = format!("{mark}[x]({link})");
                let (blocks, copied_answer) = copied(&answer);
                assert_eq!(copied_answer, format!("{mark}[x]({copy})"), "{answer}");
                assert_eq!(copied(&copied_answer).0, blocks, "{answer}");
            }
        }
    }

    #[test]
    fn a_copied_answer_reads_as_the_same_blocks() {
        let pieces = [
            "Words.",
            "Two  \nlines.",
            "## A `b` c",
            "- a\n  - **b `c`**\n- d",
            "1. a\n\n   more\n2. b",
            "- [x] a\n- [ ] b",
            "> a\n>\n> b",
            "```sh\na | b\n```",
            "    indented",
            "| a | b |\n| :-- | --: |\n| `c \\| d` | **e** f |",
            "---",
            "![alt](<a b.png>)",
        ];
        for first in pieces {
            for second in pieces {
                let answer = format!("{first}\n\n{second}");
                let (blocks, copy) = copied(&answer);
                assert_eq!(copied(&copy).0, blocks, "{answer:?} copied as {copy:?}");
            }
        }
    }

    fn rows(spec: &[(f32, Table)]) -> impl Iterator<Item = (f32, Table)> + '_ {
        spec.iter().copied()
    }

    #[test]
    fn a_cut_without_a_table_is_where_the_cap_falls() {
        let spec = [(100.0, No), (100.0, No), (100.0, No), (50.0, No)];
        assert_eq!(answer_cut(rows(&spec)), Some(2));
        // nothing to hide: the cap falls in the last row
        let spec = [(100.0, No), (100.0, No), (100.0, No)];
        assert_eq!(answer_cut(rows(&spec)), None);
    }

    #[test]
    fn a_cut_never_strands_a_tables_header() {
        // the pose that cut after "file  lines": prose to 220, the header
        // crossing the cap, the body after it
        let spec = [
            (110.0, No),
            (110.0, No),
            (28.0, Header),
            (28.0, Body),
            (28.0, Body),
            (28.0, Body),
            (40.0, No),
        ];
        // before the table: 220, 20 off the cap; after two body rows:
        // 332, 92 off: the cut goes before the table (after row 1)
        assert_eq!(answer_cut(rows(&spec)), Some(1));
        // a shorter prose: the cap falls in the first body row; before the
        // table is 50 off, two body rows in is 34 off: after them
        let spec = [
            (95.0, No),
            (95.0, No),
            (28.0, Header),
            (28.0, Body),
            (28.0, Body),
            (28.0, Body),
            (40.0, No),
        ];
        assert_eq!(answer_cut(rows(&spec)), Some(4));
    }

    #[test]
    fn a_short_table_is_cut_before_or_after_as_a_whole() {
        // a header and one body row: after them (the row after follows)
        let spec = [
            (100.0, No),
            (100.0, No),
            (28.0, Header),
            (28.0, Body),
            (30.0, No),
        ];
        // before: 200 (40 off); after the table: 256 (16 off)
        assert_eq!(answer_cut(rows(&spec)), Some(3));
        // a table at the end leaves rows only for the cut before it
        let spec = [(100.0, No), (100.0, No), (28.0, Header), (28.0, Body)];
        assert_eq!(answer_cut(rows(&spec)), Some(1));
        // and one that starts the answer has no cut before it
        let spec = [(150.0, Header), (60.0, Body), (60.0, Body), (28.0, Body)];
        assert_eq!(answer_cut(rows(&spec)), Some(2));
    }
}
