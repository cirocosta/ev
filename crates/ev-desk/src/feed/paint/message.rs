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
//! the model dropped blank lines between paragraphs, so each paragraph
//! break counts as one line.
//!
//! **Answers.** An older answer taller than 240 px shows a preview. The
//! height is the surface's (measured once a row has been prepared, the
//! estimate before), so the cut is a function of heights ([`answer_cut`]),
//! and the preview ends with the row in which the 240th pixel falls: a
//! block is never drawn in part.

use std::fmt::Write as _;
use std::ops::Range;

use ev_live::row::model::{BlockKind, Role, SpanStyle, TextBlock};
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
    let role = role_of(&rows.get(at)?.body)?;
    let same = |index: usize| {
        rows.get(index).is_some_and(|r| {
            role_of(&r.body) == Some(role) && r.depth == rows.get(at).map_or(0, |a| a.depth)
        })
    };
    let mut start = at;
    while start > 0 && at - start < SCAN && same(start - 1) {
        start -= 1;
    }
    let mut end = at + 1;
    while end < rows.len() && end - at < SCAN && same(end) {
        end += 1;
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
            RowBody::Text(block) => Some((row.id.0, lines_of(block))),
            _ => None,
        })
    };
    let (mut count, mut lines, mut first) = (0usize, 0u32, None);
    for (id, n) in blocks(range.clone()) {
        first.get_or_insert(id);
        count += 1;
        lines = lines.saturating_add(n);
    }
    let Some(head) = first else {
        return Vec::new();
    };
    // a paragraph break is a line of its own
    let breaks = u32::try_from(count - 1).unwrap_or(u32::MAX);
    let total = lines.saturating_add(breaks);
    if total <= PROMPT_LONG {
        return blocks(range).map(|(id, _)| (id, None)).collect();
    }
    // the cut block is the last that starts within the shown lines
    let (mut start, mut cut) = (0u32, (0usize, 0u32));
    for (index, (_, n)) in blocks(range.clone()).enumerate() {
        if start < PROMPT_SHOWN {
            cut = (index, PROMPT_SHOWN - start);
        }
        start += n + 1;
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

/// Where the preview of an answer made of rows `heights` tall ends: the
/// index of the row in which the cap falls, when rows follow it. `None`
/// when the answer is not taller than the cap, or the cap falls in its
/// last row, which leaves nothing to hide.
pub fn answer_cut(heights: impl Iterator<Item = f32>) -> Option<usize> {
    let mut sum = 0.0;
    let mut cut = None;
    for (index, height) in heights.enumerate() {
        if cut.is_some() {
            // a row follows the one the cap fell in
            return cut;
        }
        sum += height;
        if sum >= ANSWER_CAP {
            cut = Some(index);
        }
    }
    None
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

/// What copying the message of `range` puts on the clipboard: a prompt as
/// the reader wrote it (without surrounding space), an answer as Markdown
/// rebuilt from its blocks (the model keeps blocks, not the source).
pub fn source(rows: &Tree<LiveRow>, range: Range<usize>, role: Role) -> String {
    let blocks: Vec<&TextBlock> = rows
        .range(range)
        .filter_map(|row| match &*row.body {
            RowBody::Text(block) => Some(block),
            _ => None,
        })
        .collect();
    let mut out = String::new();
    for (at, block) in blocks.iter().enumerate() {
        if at > 0 {
            out.push_str(if role == Role::User {
                "\n\n"
            } else {
                separator(blocks[at - 1], block)
            });
        }
        if role == Role::User {
            out.push_str(&block.text);
            continue;
        }
        markdown(block, &mut out);
        match &block.kind {
            // a table's separator row follows its header
            BlockKind::TableRow {
                header: true,
                aligns,
                ..
            } => {
                out.push_str("\n|");
                for _ in 0..aligns.len().max(1) {
                    out.push_str(" --- |");
                }
            }
            // a code block ends where no later chunk of it follows
            BlockKind::Code { .. } => {
                let goes_on = blocks.get(at + 1).is_some_and(
                    |n| matches!(&n.kind, BlockKind::Code { first_line, .. } if *first_line > 1),
                );
                if !goes_on {
                    out.push_str("\n```");
                }
            }
            _ => {}
        }
    }
    out.trim().to_owned()
}

/// What stands between two blocks of an answer: a line break inside a
/// list, a quote, a table or a code block, a blank line otherwise.
fn separator(prev: &TextBlock, next: &TextBlock) -> &'static str {
    use BlockKind::{Code, ListItem, Paragraph, Quote, TableRow};
    match (&prev.kind, &next.kind) {
        (ListItem { .. }, ListItem { .. } | Paragraph)
            if next.indent > 0 || matches!(next.kind, ListItem { .. }) =>
        {
            "\n"
        }
        (Quote { .. }, Quote { .. }) | (TableRow { .. }, TableRow { .. }) => "\n",
        (Code { .. }, Code { first_line, .. }) if *first_line > 1 => "\n",
        _ => "\n\n",
    }
}

/// One block as Markdown.
fn markdown(block: &TextBlock, out: &mut String) {
    match &block.kind {
        BlockKind::Paragraph => {
            for _ in 0..block.indent {
                out.push_str("  ");
            }
            inline(block, 0..block.text.len(), out);
        }
        BlockKind::Heading(level) => {
            for _ in 0..(*level).max(1) {
                out.push('#');
            }
            out.push(' ');
            inline(block, 0..block.text.len(), out);
        }
        BlockKind::Code { lang, first_line } => {
            if *first_line <= 1 {
                out.push_str("```");
                out.push_str(lang);
                out.push('\n');
            }
            out.push_str(block.text.trim_end_matches('\n'));
        }
        BlockKind::ListItem {
            ordered,
            task,
            level,
        } => {
            for _ in 0..*level {
                out.push_str("  ");
            }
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
            for _ in 0..(*level).max(1) {
                out.push_str("> ");
            }
            inline(block, 0..block.text.len(), out);
        }
        BlockKind::TableRow { cells, .. } => {
            out.push('|');
            for cell in cells.iter() {
                out.push(' ');
                let start = (cell.start as usize).min(block.text.len());
                let end = (cell.end as usize).min(block.text.len());
                inline(block, start..end, out);
                out.push_str(" |");
            }
        }
        BlockKind::Rule => out.push_str("---"),
        BlockKind::Image { url } => {
            out.push_str("![");
            out.push_str(&block.text);
            out.push_str("](");
            out.push_str(url);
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

/// The bytes `range` of a block's text with its spans as Markdown marks.
fn inline(block: &TextBlock, range: Range<usize>, out: &mut String) {
    let mut at = range.start;
    for span in block.spans.iter() {
        let start = (span.range.start as usize).max(at);
        let end = (span.range.end as usize).min(range.end);
        if start >= end || !block.text.is_char_boundary(start) || !block.text.is_char_boundary(end)
        {
            continue;
        }
        out.push_str(&block.text[at..start]);
        let marks: &[(u8, &str)] = &[
            (SpanStyle::CODE, "`"),
            (SpanStyle::BOLD, "**"),
            (SpanStyle::ITALIC, "*"),
            (SpanStyle::STRIKE, "~~"),
        ];
        let on: Vec<&str> = marks
            .iter()
            .filter(|(bit, _)| span.style.has(*bit))
            .map(|&(_, mark)| mark)
            .collect();
        let link = span
            .link
            .as_deref()
            .filter(|_| span.style.has(SpanStyle::LINK));
        if link.is_some() {
            out.push('[');
        }
        for mark in &on {
            out.push_str(mark);
        }
        out.push_str(&block.text[start..end]);
        for mark in on.iter().rev() {
            out.push_str(mark);
        }
        if let Some(url) = link {
            out.push_str("](");
            out.push_str(url);
            out.push(')');
        }
        at = end;
    }
    if at < range.end {
        out.push_str(&block.text[at..range.end]);
    }
}
